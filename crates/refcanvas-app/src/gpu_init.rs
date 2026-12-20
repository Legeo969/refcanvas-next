//! wgpu 初始化：Vulkan 优先的 Instance / Adapter / Device 与多窗口共享 Surface 创建。
//!
//! 实测该机 Win10 + wgpu 30 下 DX12 交换链存在底部灰带与缩放闪烁（GDI 截图不可见，屏幕可见），
//! 切换到 Vulkan 后端可直接绕开；因此默认首选 Vulkan，DX12 作为兜底。
//! 如需排查对比，可通过环境变量 `REFCANVAS_BACKEND=dx12` / `dx12-dcomp` / `dx12-hwnd` / `vulkan` 切换。

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use winit::window::Window;

/// 多窗口共享的 GPU 资源（`Device` / `Queue` 内部为引用计数句柄，克隆不复制显存）。
#[derive(Clone)]
pub struct GpuShared {
    /// wgpu 实例（创建新窗口 Surface 需要）。
    pub instance: wgpu::Instance,
    /// GPU 设备。
    pub device: wgpu::Device,
    /// GPU 队列。
    pub queue: wgpu::Queue,
    /// 交换链格式（优先 sRGB）。
    pub format: wgpu::TextureFormat,
    /// 呈现模式。
    pub present_mode: wgpu::PresentMode,
    /// 合成 alpha 模式。
    pub alpha_mode: wgpu::CompositeAlphaMode,
    /// 后端名称（`DX12 (DComp)` / `DX12` / `VULKAN` 等）。
    pub backend_name: String,
    /// 适配器名称。
    pub adapter_name: String,
}

impl GpuShared {
    /// 为后续窗口创建交换链表面，复用共享 `Device` 的格式 / 呈现模式。
    pub fn surface_for(&self, window: &Arc<Window>) -> Result<WindowSurface, String> {
        let surface = self
            .instance
            .create_surface(window.clone())
            .map_err(|err| format!("create_surface failed: {err}"))?;
        let size = window.inner_size();
        Ok(WindowSurface {
            surface,
            size: [size.width.max(1), size.height.max(1)],
            format: self.format,
            present_mode: self.present_mode,
            alpha_mode: self.alpha_mode,
        })
    }
}

/// 一个窗口的交换链资源。
pub struct WindowSurface {
    /// 窗口表面（`'static` 表示表面持有窗口句柄）。
    pub surface: wgpu::Surface<'static>,
    /// 初始物理像素尺寸。
    pub size: [u32; 2],
    /// 该表面支持的格式 / 呈现模式（与 [`GpuShared`] 中的默认值一致）。
    pub format: wgpu::TextureFormat,
    /// 该表面的呈现模式。
    pub present_mode: wgpu::PresentMode,
    /// 该表面的合成 alpha 模式。
    pub alpha_mode: wgpu::CompositeAlphaMode,
}

/// 最小同步执行器：wgpu 30 的 `request_adapter` / `request_device` 均为 Future。
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

fn build_instance(backends: wgpu::Backends, use_dcomp: bool) -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    if use_dcomp {
        descriptor.backend_options.dx12.presentation_system =
            wgpu::Dx12SwapchainKind::DxgiFromVisual;
    } else {
        descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromHwnd;
    }
    wgpu::Instance::new(descriptor)
}

fn try_init_with(
    window: &Arc<Window>,
    backends: wgpu::Backends,
    use_dcomp: bool,
    tag: &str,
) -> Result<(GpuShared, WindowSurface), String> {
    let instance = build_instance(backends, use_dcomp);
    let surface = instance
        .create_surface(window.clone())
        .map_err(|err| format!("{tag} create_surface failed: {err}"))?;
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: Some(&surface),
        ..Default::default()
    }))
    .map_err(|err| format!("{tag} request_adapter failed: {err}"))?;
    let info = adapter.get_info();
    let (device, queue) = block_on(adapter.request_device(&device_descriptor()))
        .map_err(|err| format!("{tag} request_device failed: {err}"))?;
    let (format, present_mode, alpha_mode, size) = describe_surface(&surface, &adapter, window)?;
    let window_surface = WindowSurface {
        surface,
        size,
        format,
        present_mode,
        alpha_mode,
    };
    let backend_name = if info.backend == wgpu::Backend::Dx12 && use_dcomp {
        "DX12-DComp".to_string()
    } else {
        format!("{:?}", info.backend).to_uppercase()
    };
    let shared = GpuShared {
        instance,
        device,
        queue,
        format: window_surface.format,
        present_mode: window_surface.present_mode,
        alpha_mode: window_surface.alpha_mode,
        backend_name,
        adapter_name: info.name,
    };
    Ok((shared, window_surface))
}

/// 初始化共享 GPU 资源并创建首个窗口的交换链（默认 DX12 DirectComposition，失败自动回退）。
pub fn init_gpu(window: Arc<Window>) -> Result<(GpuShared, WindowSurface), String> {
    let override_mode = std::env::var("REFCANVAS_BACKEND")
        .ok()
        .map(|v| v.to_ascii_lowercase());

    match override_mode.as_deref() {
        Some("dx12") | Some("dx12-dcomp") => {
            return try_init_with(&window, wgpu::Backends::DX12, true, "dx12-dcomp");
        }
        Some("dx12-hwnd") => {
            return try_init_with(&window, wgpu::Backends::DX12, false, "dx12-hwnd");
        }
        _ => {}
    }

    // 1) 首选 Vulkan（绕开 Win10 DX12 交换链底部灰带与缩放闪烁）。
    if let Ok(ok) = try_init_with(&window, wgpu::Backends::VULKAN, false, "vulkan") {
        return Ok(ok);
    }
    // 2) 回退 DX12 DirectComposition / HWND。
    if let Ok(ok) = try_init_with(&window, wgpu::Backends::DX12, true, "dx12-dcomp") {
        return Ok(ok);
    }
    try_init_with(&window, wgpu::Backends::all(), false, "fallback")
}

fn device_descriptor() -> wgpu::DeviceDescriptor<'static> {
    wgpu::DeviceDescriptor {
        label: Some("refcanvas-device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }
}

fn describe_surface(
    surface: &wgpu::Surface<'static>,
    adapter: &wgpu::Adapter,
    window: &Window,
) -> Result<
    (
        wgpu::TextureFormat,
        wgpu::PresentMode,
        wgpu::CompositeAlphaMode,
        [u32; 2],
    ),
    String,
> {
    let caps = surface.get_capabilities(adapter);
    if caps.formats.is_empty() {
        return Err("surface reports no supported formats".to_string());
    }
    let format = caps
        .formats
        .iter()
        .copied()
        .find(wgpu::TextureFormat::is_srgb)
        .unwrap_or(caps.formats[0]);
    let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
        wgpu::PresentMode::Fifo
    } else if caps.present_modes.contains(&wgpu::PresentMode::FifoRelaxed) {
        wgpu::PresentMode::FifoRelaxed
    } else {
        caps.present_modes[0]
    };
    let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else if caps
        .alpha_modes
        .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
    {
        wgpu::CompositeAlphaMode::PreMultiplied
    } else {
        caps.alpha_modes.first().copied().unwrap_or_default()
    };
    let size = window.inner_size();
    let size = [size.width.max(1), size.height.max(1)];
    Ok((format, present_mode, alpha_mode, size))
}
