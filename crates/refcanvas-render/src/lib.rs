//! `refcanvas-render`：wgpu DX12 渲染引擎（无限画布、LOD+LRU 显存池、3D LUT 着色器）。
//!
//! 本 crate 严禁包含磁盘 IO、业务按钮逻辑或 SQLite 查询（见执行计划书 3.2 节）。
//! - M1：相机（双阻尼 + 光标锚定缩放）、LOD 选择、LRU 显存纹理池、
//!   实例化 2D Quad 着色器、棋盘格背景与 egui 叠加层；
//! - M3：scRGB `Rgba16Float` 交换链与 SDR/HDR 混排合成（[`hdr`]）、实时曝光 / Gamma /
//!   色调映射、GPU 3D LUT 硬件三线性插值与按 `M` 键原地仿色分屏。
//! - M5：3D 模型查看器与 MatCap 离屏缩略图渲染（[`viewer_3d`]）。

pub mod camera;
pub mod gpu_backend;
pub mod hdr;
pub mod lod;
pub mod overlay;
pub mod pipeline;
pub mod pool;
pub mod renderer;
pub mod scene;
pub mod shaders;
pub mod surface;
pub mod viewer_3d;

pub use camera::Camera;
pub use gpu_backend::GpuTextureBackend;
pub use hdr::{
    EGUI_OFFSCREEN_FORMAT, EguiComposite, ExposureSettings, GpuLut, HDR_SURFACE_COLOR_SPACE,
    HDR_SURFACE_FORMAT, HdrConfig, SDR_WHITE_NITS, ToneMapMode, choose_surface_config,
};
pub use lod::{LOD_THUMBNAIL_SCREEN_EDGE, LodLevel, TextureKey, choose_lod};
pub use overlay::EguiOverlay;
pub use pipeline::{GlobalsUniform, QuadInstance, QuadParams};
pub use pool::{DEFAULT_VRAM_BUDGET_BYTES, PoolError, TextureBackend, TextureDesc, TexturePool};
pub use renderer::{CanvasRenderer, ItemDrawRequest, RenderError, item_texture_keys};
pub use scene::{
    ColorRenderSettings, SceneItem, build_desired_textures, build_draw_requests,
    build_draw_requests_with_color,
};
pub use surface::{EguiFrame, RenderOutcome, SurfaceInit, SurfaceRenderer};
pub use viewer_3d::{
    DecodedImageView, MatCapParams, MeshInput, MeshInputVertex, OrbitCamera3D, THUMBNAIL_EDGE,
    VIEWER_3D_SHADER_WGSL, VIEWER_COLOR_FORMAT, VIEWER_DEPTH_FORMAT, VIEWER_SRGB_FORMAT, Viewer3D,
    Viewer3DError, ViewerGlobals, ViewerVertex,
};
