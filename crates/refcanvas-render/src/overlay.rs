//! egui 叠加层渲染：封装 `egui_wgpu::Renderer`，在画布 Pass 之后以 `LoadOp::Load` 追加 UI Pass。

/// egui 绘制器。
pub struct EguiOverlay {
    renderer: egui_wgpu::Renderer,
}

impl EguiOverlay {
    /// 创建绘制器（单采样、无深度、启用抖动）。
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let options = egui_wgpu::RendererOptions {
            msaa_samples: 1,
            depth_stencil_format: None,
            dithering: true,
            predictable_texture_filtering: false,
        };
        Self {
            renderer: egui_wgpu::Renderer::new(device, target_format, options),
        }
    }

    /// 上传纹理增量、录制 egui Pass，并返回必须在主 CommandEncoder 之前提交的附加命令缓冲。
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        primitives: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
        screen: &egui_wgpu::ScreenDescriptor,
    ) -> Vec<wgpu::CommandBuffer> {
        for (id, deltas) in &textures_delta.set {
            for image_delta in deltas {
                self.renderer
                    .update_texture(device, queue, *id, image_delta);
            }
        }
        let command_buffers = self
            .renderer
            .update_buffers(device, queue, encoder, primitives, screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("refcanvas-egui-pass"),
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
            self.renderer
                .render(&mut pass.forget_lifetime(), primitives, screen);
        }
        for id in &textures_delta.free {
            self.renderer.free_texture(id);
        }
        command_buffers
    }
}
