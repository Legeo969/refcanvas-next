//! 画布渲染器：wgpu 设备/管线/纹理池的装配与每帧绘制。
//!
//! 渲染顺序：棋盘格背景 Pass -> 实例化 Quad Pass ->（由应用层在同一 CommandEncoder 后追加
//! egui UI Pass）。本模块不读取磁盘、不查询 SQLite（见执行计划书 3.2 节）。

use std::collections::{HashMap, HashSet};

use refcanvas_core::CanvasFrameSnapshot;
use thiserror::Error;

use crate::gpu_backend::GpuTextureBackend;
use crate::hdr::{ExposureSettings, GpuLut, HdrConfig, lut_bind_group_layout};
use crate::lod::{
    LodLevel, TextureKey, choose_lod, single_texture_key, tile_grid, tile_source_rect,
};
use crate::pipeline::{GlobalsUniform, QuadInstance, QuadParams, make_quad};
use crate::pool::{DEFAULT_VRAM_BUDGET_BYTES, PoolError, TextureDesc, TexturePool};
use crate::shaders::{CHECKER_SHADER_WGSL, QUAD_SHADER_WGSL};
use refcanvas_color::LutVolume;

/// 渲染器错误。
#[derive(Debug, Error)]
pub enum RenderError {
    /// 纹理池拒绝分配。
    #[error(transparent)]
    Pool(#[from] PoolError),
    /// 上传纹理时尺寸与像素数不符。
    #[error("texture {0:?} has {1} bytes but {2}x{3} RGBA8 needs {4}")]
    PixelSizeMismatch(TextureKey, usize, u32, u32, usize),
    /// 交换链校验失败。
    #[error("surface validation error while acquiring the next frame")]
    SurfaceValidation,
    /// 上传 HDR 纹理时尺寸与像素数不符。
    #[error("HDR texture {0:?} has {1} bytes but {2}x{3} RGBA16F needs {4}")]
    HdrPixelSizeMismatch(TextureKey, usize, u32, u32, usize),
}
/// 单个条目的绘制请求（应用层由白板条目 + 纹理状态生成）。
#[derive(Debug, Clone, Copy)]
pub struct ItemDrawRequest {
    /// 条目中心（世界坐标）。
    pub position: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`。
    pub crop_uv: [f32; 4],
    /// 透明度。
    pub opacity: f32,
    /// 原始图像尺寸（像素）。
    pub natural_size: [u32; 2],
    /// 该条目可用的纹理键（由应用层按 LOD 选出并确保已上传）。
    pub texture: TextureKey,
    /// 仿色强度（`0.0`–`1.0`）。
    pub lut_strength: f32,
    /// 分屏线（屏幕逻辑像素 x）；`None` 表示不分屏。
    pub split_x: Option<f32>,
}

/// 画布渲染器。
pub struct CanvasRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_format: wgpu::TextureFormat,
    checker_pipeline: wgpu::RenderPipeline,
    quad_pipeline: wgpu::RenderPipeline,
    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    quad_bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    pool: TexturePool<GpuTextureBackend>,
    bind_groups: HashMap<TextureKey, wgpu::BindGroup>,
    clear_color: wgpu::Color,
    /// 当前 3D LUT（默认 2×2×2 单位 LUT）。
    lut: GpuLut,
    /// 显示器 HDR 配置（白点倍率 / 是否 scRGB 输出）。
    hdr: HdrConfig,
    /// 实时曝光 / Gamma / 色调映射。
    exposure: ExposureSettings,
    /// 以 RGBA16F 上传的纹理键集合（决定片元着色器走 HDR 直通还是 SDR 白点倍率）。
    hdr_keys: HashSet<TextureKey>,
}

impl CanvasRenderer {
    /// 创建渲染器：编译着色器、建立管线与 uniform，初始化默认 1024 MB 纹理池。
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface_format: wgpu::TextureFormat,
        vram_budget_bytes: Option<usize>,
    ) -> Self {
        let globals_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("refcanvas-globals-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-globals"),
            size: std::mem::size_of::<GlobalsUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("refcanvas-globals-bind-group"),
            layout: &globals_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buffer.as_entire_binding(),
            }],
        });

        let quad_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("refcanvas-quad-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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

        let lut_layout = lut_bind_group_layout(&device);
        let lut = GpuLut::identity(&device, &queue, &lut_layout);
        let checker_pipeline =
            build_checker_pipeline(&device, &globals_bind_group_layout, surface_format);
        let quad_pipeline = build_quad_pipeline(
            &device,
            &quad_bind_group_layout,
            &lut_layout,
            surface_format,
        );

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("refcanvas-quad-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let instance_capacity = 256usize;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-instances"),
            size: (instance_capacity * std::mem::size_of::<QuadInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let pool = TexturePool::new(
            GpuTextureBackend::new(device.clone()),
            vram_budget_bytes.unwrap_or(DEFAULT_VRAM_BUDGET_BYTES),
        );

        Self {
            device,
            queue,
            surface_format,
            checker_pipeline,
            quad_pipeline,
            globals_buffer,
            globals_bind_group,
            quad_bind_group_layout,
            sampler,
            instance_buffer,
            instance_capacity,
            pool,
            bind_groups: HashMap::new(),
            clear_color: wgpu::Color {
                r: 0.05,
                g: 0.05,
                b: 0.06,
                a: 1.0,
            },
            lut,
            hdr: HdrConfig::default(),
            exposure: ExposureSettings::default(),
            hdr_keys: HashSet::new(),
        }
    }

    /// 交换链纹理格式。
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    /// 当前显存预算（字节）。
    pub fn budget_bytes(&self) -> usize {
        self.pool.budget_bytes()
    }

    /// 动态调整显存预算（字节）；调低预算时立即按 LRU 淘汰并同步释放关联 BindGroup 与元数据。
    pub fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.pool.set_budget_bytes(budget_bytes);
        let pool = &self.pool;
        self.bind_groups.retain(|key, _| pool.contains(key));
        self.hdr_keys.retain(|key| pool.contains(key));
    }

    /// 已上传纹理的字节数。
    pub fn used_bytes(&self) -> usize {
        self.pool.used_bytes()
    }

    /// 显存峰值。
    pub fn peak_bytes(&self) -> usize {
        self.pool.peak_bytes()
    }

    /// 累计淘汰次数。
    pub fn evictions(&self) -> u64 {
        self.pool.evictions()
    }

    /// 纹理是否驻留。
    pub fn has_texture(&self, key: &TextureKey) -> bool {
        self.pool.contains(key)
    }

    /// 上传一张 RGBA8 图像为纹理（同键重复上传会替换旧纹理）。
    pub fn upload_rgba8(
        &mut self,
        key: TextureKey,
        width: u32,
        height: u32,
        pixels: &[u8],
        asset: refcanvas_core::AssetId,
    ) -> Result<(), RenderError> {
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(RenderError::PixelSizeMismatch(
                key,
                pixels.len(),
                width,
                height,
                expected,
            ));
        }
        self.pool.backend_mut().register(key, asset);
        self.pool.insert(key, TextureDesc::rgba8(width, height))?;
        let Some(texture) = self.pool.peek(&key) else {
            return Err(RenderError::Pool(PoolError::AllocationFailed(key)));
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.hdr_keys.remove(&key);
        self.rebuild_bind_group(key);
        Ok(())
    }

    /// 上传一张 RGBA16F 线性 HDR 图像为纹理（`pixels` 为半精度小端 RGBA 字节流）。
    pub fn upload_rgba16f(
        &mut self,
        key: TextureKey,
        width: u32,
        height: u32,
        pixels: &[u8],
        asset: refcanvas_core::AssetId,
    ) -> Result<(), RenderError> {
        let expected = width as usize * height as usize * 8;
        if pixels.len() != expected {
            return Err(RenderError::HdrPixelSizeMismatch(
                key,
                pixels.len(),
                width,
                height,
                expected,
            ));
        }
        self.pool.backend_mut().register(key, asset);
        self.pool.insert(key, TextureDesc::rgba16f(width, height))?;
        let Some(texture) = self.pool.peek(&key) else {
            return Err(RenderError::Pool(PoolError::AllocationFailed(key)));
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.hdr_keys.insert(key);
        self.rebuild_bind_group(key);
        Ok(())
    }

    /// 上传 3D LUT（33³ / 65³），后续帧立即生效（无需重建管线）。
    pub fn upload_lut(&mut self, volume: &LutVolume) {
        let Self {
            lut, device, queue, ..
        } = self;
        lut.upload(device, queue, volume);
    }

    /// 当前 3D LUT 边长（`2` 表示占位单位 LUT）。
    pub fn lut_size(&self) -> u32 {
        self.lut.size()
    }

    /// 更新显示器 HDR 配置（白点倍率 / 是否 scRGB 输出）。
    pub fn set_hdr(&mut self, hdr: HdrConfig) {
        self.hdr = hdr;
    }

    /// 当前显示器 HDR 配置。
    pub fn hdr(&self) -> HdrConfig {
        self.hdr
    }

    /// 更新实时曝光 / Gamma / 色调映射。
    pub fn set_exposure(&mut self, exposure: ExposureSettings) {
        self.exposure = exposure;
    }

    /// 当前曝光设置。
    pub fn exposure(&self) -> ExposureSettings {
        self.exposure
    }

    /// 用当前帧快照与条目绘制请求渲染到给定视图。
    ///
    /// `pixels_per_point` 为窗口 DPI 缩放（逻辑像素 -> 物理像素）。
    pub fn render<'a>(
        &'a mut self,
        encoder: &'a mut wgpu::CommandEncoder,
        target: &'a wgpu::TextureView,
        snapshot: &CanvasFrameSnapshot,
        items: &[ItemDrawRequest],
        pixels_per_point: f32,
    ) {
        let viewport_physical = [
            (snapshot.camera.viewport[0] * pixels_per_point).max(1.0),
            (snapshot.camera.viewport[1] * pixels_per_point).max(1.0),
        ];
        let globals = GlobalsUniform {
            viewport: viewport_physical,
            zoom: snapshot.camera.zoom * pixels_per_point,
            _pad0: 0.0,
            pan: snapshot.camera.pan,
            _pad1: 0.0,
            _pad2: 0.0,
            sdr_white_level: self.hdr.sdr_white_level,
            exposure_scale: self.exposure.exposure_scale(),
            gamma: self.exposure.gamma,
            tonemap_mode: self.exposure.mode.as_u32() as f32,
            hdr_output: if self.hdr.hdr_enabled { 1.0 } else { 0.0 },
            lut_size: self.lut.size() as f32,
            grayscale: if snapshot.grayscale { 1.0 } else { 0.0 },
            show_grid_dots: if snapshot.show_grid_dots { 1.0 } else { 0.0 },
        };
        self.queue
            .write_buffer(&self.globals_buffer, 0, bytemuck::bytes_of(&globals));

        // 1) 棋盘格背景。
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("refcanvas-checker-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.checker_pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // 2) 组装实例（仅绘制已上传纹理的条目）。
        let mut instances: Vec<QuadInstance> = Vec::with_capacity(items.len());
        let mut draws: Vec<TextureKey> = Vec::with_capacity(items.len());
        for item in items {
            if !self.pool.contains(&item.texture) {
                continue;
            }
            let draw = make_quad(
                QuadParams {
                    position: item.position,
                    rotation: item.rotation,
                    scale: item.scale,
                    crop_uv: item.crop_uv,
                    tex_size: [item.natural_size[0] as f32, item.natural_size[1] as f32],
                    opacity: item.opacity,
                    lut_strength: item.lut_strength,
                    // 分屏线由逻辑像素换算到物理像素（着色器用片元坐标比较）。
                    split_x: item.split_x.map(|x| x * pixels_per_point),
                    lut_enabled: item.lut_strength > 0.0,
                    hdr_source: self.hdr_keys.contains(&item.texture),
                },
                item.texture,
            );
            instances.push(draw.instance);
            draws.push(draw.texture);
        }
        if instances.is_empty() {
            return;
        }

        self.ensure_instance_capacity(instances.len());
        self.queue
            .write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&instances));

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("refcanvas-quad-pass"),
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
        pass.set_pipeline(&self.quad_pipeline);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.set_bind_group(1, self.lut.bind_group(), &[]);
        for (index, key) in draws.iter().enumerate() {
            let Some(bind_group) = self.bind_groups.get(key) else {
                continue;
            };
            pass.set_bind_group(0, bind_group, &[]);
            let i = index as u32;
            pass.draw(0..6, i..i + 1);
        }
    }

    /// 释放所有 GPU 纹理。
    pub fn clear_textures(&mut self) {
        self.pool.clear();
        self.bind_groups.clear();
        self.hdr_keys.clear();
    }

    fn ensure_instance_capacity(&mut self, needed: usize) {
        if needed <= self.instance_capacity {
            return;
        }
        let capacity = needed.next_power_of_two();
        self.instance_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-instances"),
            size: (capacity * std::mem::size_of::<QuadInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_capacity = capacity;
    }

    fn rebuild_bind_group(&mut self, key: TextureKey) {
        let Some(texture) = self.pool.peek(&key) else {
            self.bind_groups.remove(&key);
            return;
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("refcanvas-quad-bind-group"),
            layout: &self.quad_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals_buffer.as_entire_binding(),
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
        self.bind_groups.insert(key, bind_group);
    }
}

fn build_checker_pipeline(
    device: &wgpu::Device,
    globals_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("refcanvas-checker-shader"),
        source: wgpu::ShaderSource::Wgsl(CHECKER_SHADER_WGSL.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("refcanvas-checker-pipeline-layout"),
        bind_group_layouts: &[Some(globals_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("refcanvas-checker-pipeline"),
        layout: Some(&layout),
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
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_quad_pipeline(
    device: &wgpu::Device,
    quad_layout: &wgpu::BindGroupLayout,
    lut_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("refcanvas-quad-shader"),
        source: wgpu::ShaderSource::Wgsl(QUAD_SHADER_WGSL.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("refcanvas-quad-pipeline-layout"),
        bind_group_layouts: &[Some(quad_layout), Some(lut_layout)],
        immediate_size: 0,
    });
    let attributes = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 8,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 12,
            shader_location: 2,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 20,
            shader_location: 3,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 36,
            shader_location: 4,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 44,
            shader_location: 5,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 48,
            shader_location: 6,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 52,
            shader_location: 7,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 56,
            shader_location: 8,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 60,
            shader_location: 9,
        },
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("refcanvas-quad-pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<QuadInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// 计算条目应使用的纹理键列表。
///
/// - 缩略图 / 整图档位返回单个键；
/// - 超大图分块档位只返回与 `visible_world`（世界 AABB）相交的分块，避免为视口外分块发起解码。
pub fn item_texture_keys(
    asset: refcanvas_core::AssetId,
    natural: [u32; 2],
    scale: [f32; 2],
    position: [f32; 2],
    zoom: f32,
    visible_world: ([f32; 2], [f32; 2]),
) -> Vec<TextureKey> {
    let lod = choose_lod(natural, scale, zoom);
    if lod != LodLevel::Tiled {
        return single_texture_key(asset, lod).into_iter().collect();
    }
    let [cols, rows] = tile_grid(natural);
    let origin = [
        position[0] - natural[0] as f32 * scale[0] * 0.5,
        position[1] - natural[1] as f32 * scale[1] * 0.5,
    ];
    let (vmin, vmax) = visible_world;
    let mut keys = Vec::new();
    for ty in 0..rows {
        for tx in 0..cols {
            let rect = tile_source_rect(natural, tx, ty);
            if rect[2] == 0 || rect[3] == 0 {
                continue;
            }
            let tmin = [
                origin[0] + rect[0] as f32 * scale[0],
                origin[1] + rect[1] as f32 * scale[1],
            ];
            let tmax = [
                origin[0] + (rect[0] + rect[2]) as f32 * scale[0],
                origin[1] + (rect[1] + rect[3]) as f32 * scale[1],
            ];
            let intersects =
                tmax[0] > vmin[0] && tmin[0] < vmax[0] && tmax[1] > vmin[1] && tmin[1] < vmax[1];
            if intersects {
                keys.push(TextureKey::Tile {
                    asset,
                    tile_x: tx,
                    tile_y: ty,
                });
            }
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use refcanvas_core::AssetId;

    #[test]
    fn item_texture_keys_picks_single_key_for_small_images() {
        let keys = item_texture_keys(
            AssetId(1),
            [1000, 1000],
            [1.0, 1.0],
            [0.0, 0.0],
            0.1,
            ([-10000.0, -10000.0], [10000.0, 10000.0]),
        );
        assert_eq!(
            keys,
            vec![TextureKey::Thumbnail {
                asset: AssetId(1),
                edge: 256
            }]
        );

        let keys = item_texture_keys(
            AssetId(1),
            [1000, 1000],
            [1.0, 1.0],
            [0.0, 0.0],
            1.0,
            ([-10000.0, -10000.0], [10000.0, 10000.0]),
        );
        assert_eq!(keys, vec![TextureKey::Full { asset: AssetId(1) }]);
    }

    #[test]
    fn item_texture_keys_only_returns_tiles_intersecting_view() {
        // 5000x1000 的超大图，原点在 (0,0)，缩放 1；可见区域只覆盖最左侧 512px 宽的一列。
        let keys = item_texture_keys(
            AssetId(2),
            [5000, 1000],
            [1.0, 1.0],
            [2500.0, 500.0],
            1.0,
            ([0.0, 0.0], [512.0, 1000.0]),
        );
        assert_eq!(
            keys,
            vec![
                TextureKey::Tile {
                    asset: AssetId(2),
                    tile_x: 0,
                    tile_y: 0
                },
                TextureKey::Tile {
                    asset: AssetId(2),
                    tile_x: 0,
                    tile_y: 1
                },
            ]
        );
    }

    #[test]
    fn item_texture_keys_returns_empty_when_view_misses_image() {
        let keys = item_texture_keys(
            AssetId(3),
            [5000, 1000],
            [1.0, 1.0],
            [2500.0, 500.0],
            1.0,
            ([9000.0, 9000.0], [9500.0, 9500.0]),
        );
        assert!(keys.is_empty());
    }
}
