//! 交换链表面渲染器：把 [`CanvasRenderer`] 与 [`EguiOverlay`] 接到窗口 `wgpu::Surface`。
//!
//! HDR 模式下交换链使用 `Rgba16Float` + `SurfaceColorSpace::ExtendedSrgbLinear`（scRGB 线性），
//! egui 先画进 `Rgba8UnormSrgb` 离屏纹理，再由 [`EguiComposite`] 乘 `sdr_white_level` 合成；
//! SDR 模式保持原有「画布 Pass -> egui Pass」直画路径。

use refcanvas_core::CanvasFrameSnapshot;

use crate::hdr::{
    EGUI_OFFSCREEN_FORMAT, EguiComposite, ExposureSettings, HDR_SURFACE_COLOR_SPACE,
    HDR_SURFACE_FORMAT, HdrConfig,
};
use crate::overlay::EguiOverlay;
use crate::renderer::{CanvasRenderer, ItemDrawRequest, RenderError};

/// 创建 [`SurfaceRenderer`] 所需的初始化参数。
pub struct SurfaceInit {
    /// GPU 设备。
    pub device: wgpu::Device,
    /// GPU 队列。
    pub queue: wgpu::Queue,
    /// 窗口表面（`'static` 表示表面持有窗口句柄）。
    pub surface: wgpu::Surface<'static>,
    /// 交换链纹理格式（优先 sRGB）。
    pub format: wgpu::TextureFormat,
    /// 呈现模式（建议 FIFO / 垂直同步）。
    pub present_mode: wgpu::PresentMode,
    /// 合成 alpha 模式。
    pub alpha_mode: wgpu::CompositeAlphaMode,
    /// 初始物理像素尺寸。
    pub size: [u32; 2],
    /// 显存预算（字节）；`None` 使用默认 1024 MB。
    pub vram_budget_bytes: Option<usize>,
}

/// 单帧 egui 绘制数据。
pub struct EguiFrame<'a> {
    /// egui 裁剪图元。
    pub primitives: &'a [egui::ClippedPrimitive],
    /// egui 纹理增量。
    pub textures_delta: &'a egui::TexturesDelta,
    /// 逻辑像素到物理像素的缩放。
    pub pixels_per_point: f32,
}

/// 一帧的呈现结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    /// 已成功呈现。
    Presented,
    /// 表面暂时不可用（超时/遮挡），跳过本帧。
    Skipped,
    /// 表面丢失或过期，已重新配置，跳过本帧。
    Reconfigured,
}

/// 窗口表面渲染器。
pub struct SurfaceRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: CanvasRenderer,
    overlay: EguiOverlay,
    hdr: HdrConfig,
    /// HDR 模式下的 egui 离屏合成器；SDR 模式为 `None`。
    composite: Option<EguiComposite>,
    /// 延迟交换链重建标记：推迟到 `render_frame` 紧邻 `get_current_texture` 前执行，消除 Windows 缩放闪烁。
    needs_configure: bool,
}

impl SurfaceRenderer {
    /// 配置表面并创建渲染器（SDR 直画路径）。
    pub fn new(init: SurfaceInit) -> Self {
        Self::build(init, HdrConfig::sdr())
    }

    /// 以 HDR 配置创建渲染器。
    ///
    /// `hdr.hdr_enabled` 为真时交换链切换为 `Rgba16Float` + `ExtendedSrgbLinear`；
    /// 否则与 [`SurfaceRenderer::new`] 完全一致（标准 sRGB 回退）。
    pub fn new_with_hdr(init: SurfaceInit, hdr: HdrConfig) -> Self {
        Self::build(init, hdr)
    }

    fn build(init: SurfaceInit, hdr: HdrConfig) -> Self {
        let (format, color_space) = if hdr.hdr_enabled {
            (HDR_SURFACE_FORMAT, HDR_SURFACE_COLOR_SPACE)
        } else {
            (init.format, wgpu::SurfaceColorSpace::Auto)
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space,
            width: init.size[0].max(1),
            height: init.size[1].max(1),
            present_mode: init.present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: init.alpha_mode,
            view_formats: vec![],
        };
        init.surface.configure(&init.device, &config);
        let mut renderer = CanvasRenderer::new(
            init.device.clone(),
            init.queue.clone(),
            format,
            init.vram_budget_bytes,
        );
        renderer.set_hdr(hdr);
        // HDR 模式下 egui 画进 sRGB 离屏纹理（走线性输出着色器），再合成到 scRGB 交换链。
        let egui_format = if hdr.hdr_enabled {
            EGUI_OFFSCREEN_FORMAT
        } else {
            format
        };
        let overlay = EguiOverlay::new(&init.device, egui_format);
        let composite = if hdr.hdr_enabled {
            let mut composite = EguiComposite::new(&init.device, format);
            composite.set_white_level(hdr.sdr_white_level);
            Some(composite)
        } else {
            None
        };
        Self {
            device: init.device,
            queue: init.queue,
            surface: init.surface,
            config,
            renderer,
            overlay,
            hdr,
            composite,
            needs_configure: false,
        }
    }

    /// 记录窗口尺寸变化并标记延迟重建交换链（不在 `WM_SIZE` 空窗期立即清空后台缓冲）。
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if width == self.config.width && height == self.config.height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.needs_configure = true;
    }

    /// 当前交换链尺寸（物理像素）。
    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    /// 交换链纹理格式。
    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// 交换链色彩空间。
    pub fn color_space(&self) -> wgpu::SurfaceColorSpace {
        self.config.color_space
    }

    /// 当前是否处于 scRGB 线性 HDR 输出。
    pub fn is_hdr(&self) -> bool {
        self.composite.is_some()
    }

    /// 当前显示器 HDR 配置。
    pub fn hdr_config(&self) -> HdrConfig {
        self.hdr
    }

    /// 更新 SDR 白点倍率（Windows「SDR 内容亮度」滑块变化时调用，不改变交换链格式）。
    pub fn set_sdr_white_level(&mut self, sdr_white_level: f32) {
        self.hdr = self.hdr.with_white_level(sdr_white_level);
        self.renderer.set_hdr(self.hdr);
        if let Some(composite) = self.composite.as_mut() {
            composite.set_white_level(self.hdr.sdr_white_level);
        }
    }

    /// 更新曝光 / Gamma / 色调映射（实时生效，无重算）。
    pub fn set_exposure(&mut self, exposure: ExposureSettings) {
        self.renderer.set_exposure(exposure);
    }

    /// GPU 设备。
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// GPU 队列。
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// 画布渲染器（只读：显存统计、纹理驻留查询）。
    pub fn renderer(&self) -> &CanvasRenderer {
        &self.renderer
    }

    /// 画布渲染器（可变：上传纹理 / LUT / 曝光）。
    pub fn renderer_mut(&mut self) -> &mut CanvasRenderer {
        &mut self.renderer
    }

    /// 渲染一帧：画布 Pass + 可选 egui Pass（HDR 下经离屏合成），然后提交并呈现。
    pub fn render_frame(
        &mut self,
        snapshot: &CanvasFrameSnapshot,
        items: &[ItemDrawRequest],
        pixels_per_point: f32,
        egui_frame: Option<EguiFrame<'_>>,
    ) -> Result<RenderOutcome, RenderError> {
        if self.needs_configure {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            self.surface.configure(&self.device, &self.config);
            self.needs_configure = false;
        }
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                match self.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(texture)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => {
                        return Ok(RenderOutcome::Skipped);
                    }
                    wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                        return Ok(RenderOutcome::Reconfigured);
                    }
                    wgpu::CurrentSurfaceTexture::Validation => {
                        return Err(RenderError::SurfaceValidation);
                    }
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(RenderOutcome::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(RenderError::SurfaceValidation);
            }
        };

        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("refcanvas-frame-encoder"),
            });
        self.renderer
            .render(&mut encoder, &view, snapshot, items, pixels_per_point);

        let mut commands = Vec::new();
        if let Some(frame) = egui_frame {
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [self.config.width, self.config.height],
                pixels_per_point: frame.pixels_per_point,
            };
            match self.composite.as_mut() {
                Some(composite) => {
                    let size = [self.config.width, self.config.height];
                    let offscreen = composite.offscreen_view(&self.device, size);
                    commands = self.overlay.paint(
                        &self.device,
                        &self.queue,
                        &mut encoder,
                        offscreen,
                        frame.primitives,
                        frame.textures_delta,
                        &screen,
                    );
                    composite.composite(&self.queue, &mut encoder, &view);
                }
                None => {
                    commands = self.overlay.paint(
                        &self.device,
                        &self.queue,
                        &mut encoder,
                        &view,
                        frame.primitives,
                        frame.textures_delta,
                        &screen,
                    );
                }
            }
        }
        commands.push(encoder.finish());
        self.queue.submit(commands);
        self.queue.present(surface_texture);
        Ok(RenderOutcome::Presented)
    }
}
