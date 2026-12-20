//! 3D 模型画布内查看器与 MatCap 离屏缩略图渲染（对应执行计划书 M5-T1）。
//!
//! 本模块只关心 GPU 侧：接收由 `refcanvas-media::preview_3d_doc` 解析好的三角形网格、
//! 维护「轨道相机（Orbit） + MatCap 着色」管线，并支持：
//! - **离屏缩略图**：[`Viewer3D::render_offscreen`] 渲染到 `Rgba8Unorm` 纹理并回读为
//!   [`DecodedImageView`]（RGBA8），供抽屉卡片与资产缩略图使用；
//! - **画布内交互预览**：[`Viewer3D::render_to_view`] 直接渲染到调用方提供的 `TextureView`
//!   （由应用层合成进 egui 浮层或离屏纹理），配合 [`OrbitCamera3D`] 实现双击旋转查看。
//!
//! 本模块不读取磁盘、不查询 SQLite、不依赖 `refcanvas-media`（见执行计划书 3.2 节）。

use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;

use bytemuck::{Pod, Zeroable};
use thiserror::Error;

use math::{Mat4, Vec3};

/// 线框叠加唯一边数量安全上限（150 万条边 ≈ 100 万三角面闭合高模无截断）。
const MAX_WIRE_EDGES: usize = 1_500_000;
/// 3D 查看器默认背景色（RGBA，线性空间）。
pub const VIEWER_BACKGROUND: [f32; 4] = [0.07, 0.075, 0.085, 1.0];
/// 离屏缩略图默认边长（像素）。
pub const THUMBNAIL_EDGE: u32 = 512;
/// 离屏缩略图的深度纹理格式。
pub const VIEWER_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// 离屏缩略图的颜色纹理格式（`Rgba8Unorm` 便于直接回读且不做 sRGB 双重转换）。
pub const VIEWER_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// 画布内查看器渲染到 egui 纹理时使用的格式（sRGB）。
pub const VIEWER_SRGB_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// 极简三维数学：只为 3D 查看器服务，避免为 render crate 引入额外数学依赖。
///
/// 矩阵一律**行主序**存储（`m[row][col]`），写入 GPU 前转置为 WGSL 的列主序。
mod math {
    /// 三维向量。
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Vec3(pub [f32; 3]);

    impl Vec3 {
        /// 构造。
        pub const fn new(x: f32, y: f32, z: f32) -> Self {
            Self([x, y, z])
        }
        /// 减法。
        pub fn sub(self, other: Self) -> Self {
            Self([
                self.0[0] - other.0[0],
                self.0[1] - other.0[1],
                self.0[2] - other.0[2],
            ])
        }
        /// 数乘。
        pub fn mul(self, scalar: f32) -> Self {
            Self([self.0[0] * scalar, self.0[1] * scalar, self.0[2] * scalar])
        }
        /// 点积。
        pub fn dot(self, other: Self) -> f32 {
            self.0[0] * other.0[0] + self.0[1] * other.0[1] + self.0[2] * other.0[2]
        }
        /// 叉积。
        pub fn cross(self, other: Self) -> Self {
            Self([
                self.0[1] * other.0[2] - self.0[2] * other.0[1],
                self.0[2] * other.0[0] - self.0[0] * other.0[2],
                self.0[0] * other.0[1] - self.0[1] * other.0[0],
            ])
        }
        /// 长度。
        pub fn length(self) -> f32 {
            self.dot(self).sqrt()
        }
        /// 归一化（零向量返回原型）。
        pub fn normalize(self) -> Self {
            let len = self.length();
            if len > 1.0e-8 {
                self.mul(1.0 / len)
            } else {
                self
            }
        }
    }

    /// 4×4 矩阵（行主序）。
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Mat4(pub [[f32; 4]; 4]);

    impl Mat4 {
        /// 透视投影（右手系，WebGPU 深度区间 `0..1`）。
        pub fn perspective(fov_y_radians: f32, aspect: f32, near: f32, far: f32) -> Self {
            let f = 1.0 / (fov_y_radians * 0.5).tan();
            let nf = 1.0 / (near - far);
            Self([
                [f / aspect.max(1.0e-4), 0.0, 0.0, 0.0],
                [0.0, f, 0.0, 0.0],
                [0.0, 0.0, far * nf, far * near * nf],
                [0.0, 0.0, -1.0, 0.0],
            ])
        }

        /// 视图矩阵（右手系，看向 `-z`）。
        pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
            let f = target.sub(eye).normalize();
            let s = f.cross(up).normalize();
            let u = s.cross(f);
            Self([
                [s.0[0], s.0[1], s.0[2], -s.dot(eye)],
                [u.0[0], u.0[1], u.0[2], -u.dot(eye)],
                [-f.0[0], -f.0[1], -f.0[2], f.dot(eye)],
                [0.0, 0.0, 0.0, 1.0],
            ])
        }

        /// 矩阵乘法 `self * other`。
        pub fn mul(&self, other: &Self) -> Self {
            let mut out = [[0.0_f32; 4]; 4];
            for (row, out_row) in out.iter_mut().enumerate() {
                for (col, cell) in out_row.iter_mut().enumerate() {
                    *cell = (0..4).map(|k| self.0[row][k] * other.0[k][col]).sum();
                }
            }
            Self(out)
        }

        /// 转置。
        pub fn transpose(&self) -> Self {
            let mut out = [[0.0_f32; 4]; 4];
            for (row, out_row) in out.iter_mut().enumerate() {
                for (col, cell) in out_row.iter_mut().enumerate() {
                    *cell = self.0[col][row];
                }
            }
            Self(out)
        }

        /// 列主序展开（直接喂给 WGSL `mat4x4<f32>`）。
        pub fn to_col_major(self) -> [[f32; 4]; 4] {
            self.transpose().0
        }
    }
}

/// MatCap 光照参数（着色器与 CPU 侧共用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatCapParams {
    /// 基础颜色（线性 RGB）。
    pub base_color: [f32; 3],
    /// 高光强度。
    pub specular: f32,
    /// 环境光强度。
    pub ambient: f32,
    /// 金属度（0 塑料 -> 1 金属）。
    pub metallic: f32,
}

impl Default for MatCapParams {
    fn default() -> Self {
        Self {
            base_color: [0.78, 0.80, 0.84],
            specular: 0.65,
            ambient: 0.22,
            metallic: 0.15,
        }
    }
}

/// 轨道相机（双击拖动旋转 / 滚轮缩放）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitCamera3D {
    /// 水平角（弧度，绕 Y 轴）。
    pub yaw: f32,
    /// 俯仰角（弧度，限制在 ±85°）。
    pub pitch: f32,
    /// 相机到目标的距离。
    pub distance: f32,
    /// 视场角（弧度）。
    pub fov_y: f32,
}

impl Default for OrbitCamera3D {
    fn default() -> Self {
        Self {
            yaw: 0.6,
            pitch: 0.35,
            distance: 3.0,
            fov_y: 45.0_f32.to_radians(),
        }
    }
}

impl OrbitCamera3D {
    /// 累积旋转（弧度）。
    pub fn orbit(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.yaw += delta_yaw;
        self.pitch = (self.pitch + delta_pitch).clamp(-FRAC_PI_2 + 0.05, FRAC_PI_2 - 0.05);
    }

    /// 缩放距离（`factor < 1` 拉近）。
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(0.5, 40.0);
    }

    /// 相机位置（始终看向原点）。
    pub fn eye(&self) -> [f32; 3] {
        let cp = self.pitch.cos();
        [
            self.distance * cp * self.yaw.sin(),
            self.distance * self.pitch.sin(),
            self.distance * cp * self.yaw.cos(),
        ]
    }

    /// 视图矩阵。
    pub fn view_matrix(&self) -> Mat4 {
        let eye = self.eye();
        Mat4::look_at(
            Vec3::new(eye[0], eye[1], eye[2]),
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        )
    }

    /// 投影矩阵（`aspect = 宽 / 高`）。
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        Mat4::perspective(self.fov_y, aspect, 0.05, 100.0)
    }

    /// 视图投影矩阵（列主序，供 uniform 使用）。
    pub fn view_projection_col_major(&self, aspect: f32) -> [[f32; 4]; 4] {
        self.projection_matrix(aspect)
            .mul(&self.view_matrix())
            .to_col_major()
    }
}

/// GPU 顶点布局（与 WGSL `Vertex` 一致，共 32 字节）。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ViewerVertex {
    /// 顶点位置。
    pub position: [f32; 3],
    /// 顶点法线。
    pub normal: [f32; 3],
    /// 纹理坐标（当前着色器保留）。
    pub uv: [f32; 2],
}

/// 3D 查看器 uniform（与 WGSL `ViewerGlobals` 布局一致，共 128 字节）。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ViewerGlobals {
    /// 视图投影矩阵（列主序）。
    pub view_proj: [[f32; 4]; 4],
    /// 基础颜色 + alpha。
    pub base_color: [f32; 4],
    /// 高光强度 / 环境光强度 / 金属度 / 保留填充。
    pub lighting: [f32; 4],
    /// 视口尺寸（宽, 高）+ 保留填充。
    pub viewport: [f32; 4],
    /// 相机位置 + 距离。
    pub camera: [f32; 4],
}

impl ViewerGlobals {
    /// 由相机与参数构建 uniform。
    pub fn new(
        camera: &OrbitCamera3D,
        aspect: f32,
        viewport: [f32; 2],
        params: MatCapParams,
    ) -> Self {
        let eye = camera.eye();
        Self {
            view_proj: camera.view_projection_col_major(aspect),
            base_color: [
                params.base_color[0],
                params.base_color[1],
                params.base_color[2],
                1.0,
            ],
            lighting: [params.specular, params.ambient, params.metallic, 0.0],
            viewport: [viewport[0], viewport[1], 0.0, 0.0],
            camera: [eye[0], eye[1], eye[2], camera.distance],
        }
    }
}

/// WGSL：MatCap 风格的 3D 网格着色器（顶点变换 + 主光/补光 + 高光 + 轮廓光）。
pub const VIEWER_3D_SHADER_WGSL: &str = r#"
struct ViewerGlobals {
    // 视图投影矩阵（列主序）  @0
    view_proj: mat4x4<f32>,
    // 基础颜色 + alpha  @64
    base_color: vec4<f32>,
    // specular / ambient / metallic / pad  @80
    lighting: vec4<f32>,
    // viewport.xy + pad  @96
    viewport: vec4<f32>,
    // camera.xyz + distance  @112
    camera: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: ViewerGlobals;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) view_dir: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(vertex: Vertex) -> VsOut {
    var out: VsOut;
    out.clip = globals.view_proj * vec4<f32>(vertex.position, 1.0);
    out.world_normal = vertex.normal;
    out.view_dir = normalize(globals.camera.xyz - vertex.position);
    out.uv = vertex.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let v = normalize(in.view_dir);
    let base = globals.base_color.rgb;
    let specular = globals.lighting.x;
    let ambient = globals.lighting.y;
    let metallic = globals.lighting.z;

    // 主光来自左上前方，补光来自右后方（两盏平行光近似 MatCap 的分区明暗）。
    let key_dir = normalize(vec3<f32>(-0.4, 0.75, 0.55));
    let fill_dir = normalize(vec3<f32>(0.6, -0.2, -0.5));
    let key = max(dot(n, key_dir), 0.0);
    let fill = max(dot(n, fill_dir), 0.0) * 0.35;
    let half_dir = normalize(key_dir + v);
    let spec = pow(max(dot(n, half_dir), 0.0), 48.0) * specular;

    let diffuse = base * (ambient + key + fill);
    let specular_color = mix(vec3<f32>(1.0, 1.0, 1.0), base, metallic) * spec;
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0) * 0.25 * mix(vec3<f32>(1.0, 1.0, 1.0), base, 0.5);

    // 线性空间合成为 sRGB 编码输出（离屏纹理为 Rgba8Unorm，需要手动编码）。
    let linear = diffuse + specular_color + rim;
    let encoded = pow(clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    return vec4<f32>(encoded, globals.base_color.a);
}
"#;

/// 3D 地面网格、RGB 坐标轴与线框叠加着色器（复用 ViewerGlobals 与 ViewerVertex）。
const VIEWER_LINE_SHADER_WGSL: &str = r#"
struct Globals {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    base_color: vec4<f32>,
    material: vec4<f32>,
    viewport: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> globals: Globals;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_line(input: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = globals.view_proj * vec4<f32>(input.position, 1.0);
    out.color = input.color;
    return out;
}

@vertex
fn vs_wireframe(input: VsIn) -> VsOut {
    var out: VsOut;
    var clip = globals.view_proj * vec4<f32>(input.position, 1.0);
    // 裁剪空间深度微偏移防止 Z-fighting，同时保留背面线框遮挡关系。
    clip.z = clip.z - 0.00025 * clip.w;
    out.clip = clip;
    out.color = input.color;
    return out;
}

@fragment
fn fs_line_color(input: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(input.color, 1.0);
}

@fragment
fn fs_wireframe(_input: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(0.06, 0.08, 0.11, 0.36);
}
"#;

/// 3D 查看器错误。
#[derive(Debug, Error)]
pub enum Viewer3DError {
    /// GPU 回读失败（设备丢失或映射超时）。
    #[error("回读 3D 缩略图像素失败: {0}")]
    Readback(String),
    /// 视图格式不受支持。
    #[error("3D 查看器不支持目标纹理格式 {0:?}")]
    UnsupportedFormat(wgpu::TextureFormat),
    /// 网格数据为空。
    #[error("网格数据为空，无法渲染")]
    EmptyMesh,
}

/// 3D 网格顶点输入（由 `refcanvas-media::MeshVertex` 转换而来，避免跨 crate 依赖）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshInputVertex {
    /// 顶点位置。
    pub position: [f32; 3],
    /// 顶点法线。
    pub normal: [f32; 3],
    /// 纹理坐标。
    pub uv: [f32; 2],
}

/// 提交给 3D 查看器的网格。
#[derive(Debug, Clone, PartialEq)]
pub struct MeshInput {
    /// 顶点列表。
    pub vertices: Vec<MeshInputVertex>,
    /// 三角形索引。
    pub indices: Vec<u32>,
}

impl MeshInput {
    /// 把任意包围盒的网格居中并缩放到单位球内（`[-1, 1]`，中心为原点）。
    pub fn normalized(
        vertices: impl IntoIterator<Item = MeshInputVertex>,
        indices: &[u32],
        center: [f32; 3],
        radius: f32,
    ) -> Self {
        let scale = if radius > f32::EPSILON {
            1.0 / radius
        } else {
            1.0
        };
        let vertices: Vec<MeshInputVertex> = vertices
            .into_iter()
            .map(|vertex| MeshInputVertex {
                position: [
                    (vertex.position[0] - center[0]) * scale,
                    (vertex.position[1] - center[1]) * scale,
                    (vertex.position[2] - center[2]) * scale,
                ],
                normal: vertex.normal,
                uv: vertex.uv,
            })
            .collect();
        Self {
            vertices,
            indices: indices.to_vec(),
        }
    }

    /// 三角形数量。
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// 是否包含可渲染的三角形。
    pub fn is_renderable(&self) -> bool {
        !self.vertices.is_empty() && self.indices.len() >= 3
    }
}

/// 单个驻留 GPU 的网格。
struct GpuMesh {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    wire_index_buffer: wgpu::Buffer,
    wire_index_count: u32,
}

/// 离屏渲染目标（颜色 + 深度纹理）。
struct OffscreenTarget {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
}

/// 3D 模型查看器（每个窗口 / 需要缩略图的渲染器各持一份，不使用全局共享状态）。
pub struct Viewer3D {
    device: wgpu::Device,
    queue: wgpu::Queue,
    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    /// 每种目标格式一套管线（线性离屏 / sRGB egui 纹理）。
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// 地面网格与 RGB 坐标轴 LineList 管线。
    line_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// 模型线框叠加 LineList 管线（不依赖 POLYGON_MODE_LINE，全显卡通用）。
    wire_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    grid_vertex_buffer: wgpu::Buffer,
    grid_vertex_count: u32,
    meshes: HashMap<u64, GpuMesh>,
    targets: HashMap<(u32, u32), OffscreenTarget>,
    /// 轨道相机（拖拽旋转 / 滚轮缩放）。
    pub camera: OrbitCamera3D,
    /// MatCap 光照参数。
    pub params: MatCapParams,
    /// 是否显示地面参考网格与 RGB 坐标轴。
    pub show_grid: bool,
    /// 是否叠加模型线框。
    pub wireframe: bool,
}

impl Viewer3D {
    /// 创建查看器（编译着色器并建立两种目标格式的管线）。
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-globals"),
            size: std::mem::size_of::<ViewerGlobals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("refcanvas-viewer3d-globals-layout"),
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
        let globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("refcanvas-viewer3d-globals-bind-group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buffer.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("refcanvas-viewer3d-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("refcanvas-viewer3d-shader"),
            source: wgpu::ShaderSource::Wgsl(VIEWER_3D_SHADER_WGSL.into()),
        });
        let mut pipelines = HashMap::new();
        pipelines.insert(
            VIEWER_COLOR_FORMAT,
            build_pipeline(&device, &pipeline_layout, &shader, VIEWER_COLOR_FORMAT),
        );
        pipelines.insert(
            VIEWER_SRGB_FORMAT,
            build_pipeline(&device, &pipeline_layout, &shader, VIEWER_SRGB_FORMAT),
        );
        let line_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("refcanvas-viewer3d-line-shader"),
            source: wgpu::ShaderSource::Wgsl(VIEWER_LINE_SHADER_WGSL.into()),
        });
        let mut line_pipelines = HashMap::new();
        line_pipelines.insert(
            VIEWER_COLOR_FORMAT,
            build_line_pipeline(
                &device,
                &pipeline_layout,
                &line_shader,
                "vs_line",
                "fs_line_color",
                VIEWER_COLOR_FORMAT,
            ),
        );
        line_pipelines.insert(
            VIEWER_SRGB_FORMAT,
            build_line_pipeline(
                &device,
                &pipeline_layout,
                &line_shader,
                "vs_line",
                "fs_line_color",
                VIEWER_SRGB_FORMAT,
            ),
        );
        let mut wire_pipelines = HashMap::new();
        wire_pipelines.insert(
            VIEWER_COLOR_FORMAT,
            build_line_pipeline(
                &device,
                &pipeline_layout,
                &line_shader,
                "vs_wireframe",
                "fs_wireframe",
                VIEWER_COLOR_FORMAT,
            ),
        );
        wire_pipelines.insert(
            VIEWER_SRGB_FORMAT,
            build_line_pipeline(
                &device,
                &pipeline_layout,
                &line_shader,
                "vs_wireframe",
                "fs_wireframe",
                VIEWER_SRGB_FORMAT,
            ),
        );
        let grid_verts = build_studio_grid_vertices();
        let grid_vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-grid"),
            size: (grid_verts.len() * std::mem::size_of::<ViewerVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&grid_vertex_buffer, 0, bytemuck::cast_slice(&grid_verts));
        Self {
            device,
            queue,
            globals_buffer,
            globals_bind_group,
            pipelines,
            line_pipelines,
            wire_pipelines,
            grid_vertex_buffer,
            grid_vertex_count: grid_verts.len() as u32,
            meshes: HashMap::new(),
            targets: HashMap::new(),
            camera: OrbitCamera3D::default(),
            params: MatCapParams::default(),
            show_grid: true,
            wireframe: false,
        }
    }

    /// 上传（或替换）一个网格；`key` 由调用方给出（通常为资产 id）。
    pub fn upload_mesh(&mut self, key: u64, mesh: &MeshInput) -> Result<(), Viewer3DError> {
        if !mesh.is_renderable() {
            return Err(Viewer3DError::EmptyMesh);
        }
        let vertices: Vec<ViewerVertex> = mesh
            .vertices
            .iter()
            .map(|vertex| ViewerVertex {
                position: vertex.position,
                normal: vertex.normal,
                uv: vertex.uv,
            })
            .collect();
        let vertex_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-vertices"),
            size: (vertices.len() * std::mem::size_of::<ViewerVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&vertex_buffer, 0, bytemuck::cast_slice(&vertices));
        let index_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-indices"),
            size: (mesh.indices.len() * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&index_buffer, 0, bytemuck::cast_slice(&mesh.indices));
        let wire_indices = build_wireframe_indices(&mesh.indices);
        let wire_index_count = wire_indices.len() as u32;
        let wire_bytes: &[u32] = if wire_indices.is_empty() {
            &[0_u32, 0_u32]
        } else {
            &wire_indices
        };
        let wire_index_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-wire-indices"),
            size: std::mem::size_of_val(wire_bytes) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&wire_index_buffer, 0, bytemuck::cast_slice(wire_bytes));
        self.meshes.insert(
            key,
            GpuMesh {
                vertex_buffer,
                index_buffer,
                index_count: mesh.indices.len() as u32,
                wire_index_buffer,
                wire_index_count,
            },
        );
        Ok(())
    }

    /// 网格是否已上传。
    pub fn has_mesh(&self, key: u64) -> bool {
        self.meshes.contains_key(&key)
    }

    /// 移除网格（切换模型时释放显存）。
    pub fn remove_mesh(&mut self, key: u64) {
        self.meshes.remove(&key);
    }

    /// 当前驻留的网格数量。
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// 释放指定尺寸的离屏目标。
    pub fn release_target(&mut self, edge: u32) {
        self.targets.remove(&(edge.max(16), edge.max(16)));
    }

    /// 离屏目标（懒创建，按尺寸复用）。
    fn ensure_target(&mut self, width: u32, height: u32) {
        let width = width.max(16);
        let height = height.max(16);
        if self.targets.contains_key(&(width, height)) {
            return;
        }
        let color = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("refcanvas-viewer3d-color"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWER_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let depth = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("refcanvas-viewer3d-depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWER_DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
        self.targets.insert(
            (width, height),
            OffscreenTarget {
                color,
                color_view,
                depth_view,
            },
        );
    }

    /// 写入 uniform（相机 + 参数 + 视口）。
    fn write_globals(&self, width: u32, height: u32) {
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        let globals = ViewerGlobals::new(
            &self.camera,
            aspect,
            [width as f32, height as f32],
            self.params,
        );
        self.queue
            .write_buffer(&self.globals_buffer, 0, bytemuck::bytes_of(&globals));
    }

    /// 在已有 `RenderPass` 中绑定并绘制指定网格。
    fn draw_mesh(&self, pass: &mut wgpu::RenderPass<'_>, key: u64) {
        let Some(mesh) = self.meshes.get(&key) else {
            return;
        };
        pass.set_bind_group(0, &self.globals_bind_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }

    /// 渲染到正方形离屏纹理并回读为 RGBA8 图像（用于画廊缩略图）。
    pub fn render_offscreen(
        &mut self,
        mesh_key: u64,
        edge: u32,
    ) -> Result<DecodedImageView, Viewer3DError> {
        self.render_offscreen_sized(mesh_key, edge, edge)
    }

    /// 渲染到任意宽高的离屏纹理并回读为 RGBA8（支持宽屏大视口 + 地面网格/坐标轴 + 线框叠加）。
    pub fn render_offscreen_sized(
        &mut self,
        mesh_key: u64,
        width: u32,
        height: u32,
    ) -> Result<DecodedImageView, Viewer3DError> {
        let width = width.clamp(16, 1280);
        let height = height.clamp(16, 1280);
        if !self.meshes.contains_key(&mesh_key) {
            return Err(Viewer3DError::EmptyMesh);
        }
        let pipeline = self
            .pipelines
            .get(&VIEWER_COLOR_FORMAT)
            .cloned()
            .ok_or(Viewer3DError::UnsupportedFormat(VIEWER_COLOR_FORMAT))?;
        let line_pipeline = self.line_pipelines.get(&VIEWER_COLOR_FORMAT).cloned();
        let wire_pipeline = self.wire_pipelines.get(&VIEWER_COLOR_FORMAT).cloned();
        self.ensure_target(width, height);
        let Some(target) = self.targets.get(&(width, height)) else {
            return Err(Viewer3DError::Readback("离屏目标创建失败".to_string()));
        };
        let color_view = target.color_view.clone();
        let depth_view = target.depth_view.clone();
        self.write_globals(width, height);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("refcanvas-viewer3d-offscreen"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("refcanvas-viewer3d-offscreen-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(background_color()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if self.show_grid
                && let Some(lp) = line_pipeline.as_ref()
            {
                pass.set_pipeline(lp);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_vertex_buffer(0, self.grid_vertex_buffer.slice(..));
                pass.draw(0..self.grid_vertex_count, 0..1);
            }
            pass.set_pipeline(&pipeline);
            self.draw_mesh(&mut pass, mesh_key);
            if self.wireframe
                && let Some(wp) = wire_pipeline.as_ref()
                && let Some(mesh) = self.meshes.get(&mesh_key)
                && mesh.wire_index_count > 0
            {
                pass.set_pipeline(wp);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.set_index_buffer(mesh.wire_index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.wire_index_count, 0, 0..1);
            }
        }
        let pixels = self.readback(encoder, width, height)?;
        Ok(DecodedImageView {
            width,
            height,
            pixels,
        })
    }

    /// 把离屏颜色纹理复制到 CPU 可见缓冲并回读为 RGBA8（去掉 256 字节行对齐填充）。
    fn readback(
        &self,
        mut encoder: wgpu::CommandEncoder,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, Viewer3DError> {
        let unpadded = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;
        let target = self
            .targets
            .get(&(width, height))
            .ok_or_else(|| Viewer3DError::Readback("离屏目标不存在".to_string()))?;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-viewer3d-readback"),
            size: (padded * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|err| Viewer3DError::Readback(err.to_string()))?;
        rx.recv()
            .map_err(|err| Viewer3DError::Readback(err.to_string()))?
            .map_err(|err| Viewer3DError::Readback(err.to_string()))?;
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|err| Viewer3DError::Readback(err.to_string()))?;
        let mut pixels = Vec::with_capacity((unpadded * height) as usize);
        let row = unpadded as usize;
        for y in 0..height as usize {
            let start = y * padded as usize;
            pixels.extend_from_slice(&mapped[start..start + row]);
        }
        drop(mapped);
        buffer.unmap();
        Ok(pixels)
    }

    /// 渲染到调用方提供的 `TextureView`（画布内双击旋转查看器）。
    ///
    /// `target_format` 为视图格式（离屏纹理用 [`VIEWER_COLOR_FORMAT`]，egui 纹理用
    /// [`VIEWER_SRGB_FORMAT`]）；`depth` 为可选的深度视图，深度格式必须为
    /// [`VIEWER_DEPTH_FORMAT`]。
    pub fn render_to_view(
        &mut self,
        mesh_key: u64,
        target: &wgpu::TextureView,
        depth: Option<&wgpu::TextureView>,
        target_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Result<(), Viewer3DError> {
        if !self.meshes.contains_key(&mesh_key) {
            return Err(Viewer3DError::EmptyMesh);
        }
        let pipeline = self
            .pipelines
            .get(&target_format)
            .cloned()
            .ok_or(Viewer3DError::UnsupportedFormat(target_format))?;
        self.write_globals(width.max(1), height.max(1));
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("refcanvas-viewer3d-view"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("refcanvas-viewer3d-view-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(background_color()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth.map(|view| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            self.draw_mesh(&mut pass, mesh_key);
        }
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }
}

/// 回读得到的 RGBA8 图像（避免 render 依赖 media crate）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImageView {
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
    /// RGBA8 像素。
    pub pixels: Vec<u8>,
}

fn background_color() -> wgpu::Color {
    wgpu::Color {
        r: VIEWER_BACKGROUND[0] as f64,
        g: VIEWER_BACKGROUND[1] as f64,
        b: VIEWER_BACKGROUND[2] as f64,
        a: VIEWER_BACKGROUND[3] as f64,
    }
}

fn build_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("refcanvas-viewer3d-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ViewerVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 12,
                        shader_location: 1,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x2,
                        offset: 24,
                        shader_location: 2,
                    },
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            // 不同来源的网格绕序不一致，统一关闭背面剔除避免模型缺面。
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: VIEWER_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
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

fn build_wireframe_indices(indices: &[u32]) -> Vec<u32> {
    let est_edges = (indices.len() / 2).min(MAX_WIRE_EDGES);
    let mut seen_edges = HashSet::with_capacity(est_edges);
    let mut wire_indices = Vec::with_capacity(est_edges * 2);
    'tris: for tri in indices.chunks_exact(3) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            if a == b {
                continue;
            }
            let edge = (a.min(b), a.max(b));
            if seen_edges.insert(edge) {
                wire_indices.push(edge.0);
                wire_indices.push(edge.1);
                if seen_edges.len() >= MAX_WIRE_EDGES {
                    break 'tris;
                }
            }
        }
    }
    wire_indices
}

fn build_line_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vertex_entry: &str,
    fragment_entry: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("refcanvas-viewer3d-line-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ViewerVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 12,
                        shader_location: 1,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x2,
                        offset: 24,
                        shader_location: 2,
                    },
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: VIEWER_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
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

fn build_studio_grid_vertices() -> Vec<ViewerVertex> {
    let mut verts = Vec::new();
    let y = -0.85_f32;
    let half = 3.0_f32;
    let steps = 12_i32;
    let grid_col = [0.20_f32, 0.21, 0.24];
    let major_col = [0.29_f32, 0.30, 0.35];
    let push_line = |v: &mut Vec<ViewerVertex>, a: [f32; 3], b: [f32; 3], color: [f32; 3]| {
        v.push(ViewerVertex {
            position: a,
            normal: color,
            uv: [0.0, 0.0],
        });
        v.push(ViewerVertex {
            position: b,
            normal: color,
            uv: [0.0, 0.0],
        });
    };
    for i in -steps..=steps {
        let t = (i as f32 / steps as f32) * half;
        if i == 0 {
            continue;
        }
        let col = if i % 4 == 0 { major_col } else { grid_col };
        push_line(&mut verts, [t, y, -half], [t, y, half], col);
        push_line(&mut verts, [-half, y, t], [half, y, t], col);
    }
    // RGB 坐标轴（X 红 / Y 绿 / Z 蓝）
    push_line(
        &mut verts,
        [-half, y, 0.0],
        [half, y, 0.0],
        [0.88, 0.30, 0.30],
    );
    push_line(
        &mut verts,
        [0.0, y, -half],
        [0.0, y, half],
        [0.24, 0.55, 0.96],
    );
    push_line(
        &mut verts,
        [0.0, y, 0.0],
        [0.0, 1.4, 0.0],
        [0.25, 0.80, 0.44],
    );
    verts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_globals_layout_matches_wgsl() {
        // mat4 (64) + vec4 * 4 (64) = 128 字节。
        assert_eq!(std::mem::size_of::<ViewerGlobals>(), 128);
        assert_eq!(std::mem::align_of::<ViewerGlobals>(), 4);
    }

    #[test]
    fn viewer_vertex_layout_matches_wgsl() {
        assert_eq!(std::mem::size_of::<ViewerVertex>(), 32);
    }

    #[test]
    fn orbit_camera_clamps_pitch_and_zoom() {
        let mut camera = OrbitCamera3D::default();
        camera.orbit(0.0, 100.0);
        assert!(camera.pitch < FRAC_PI_2);
        assert!(camera.pitch > FRAC_PI_2 - 0.2);
        camera.orbit(0.0, -100.0);
        assert!(camera.pitch > -FRAC_PI_2);
        camera.zoom(0.001);
        assert!(camera.distance >= 0.5);
        camera.zoom(1000.0);
        assert!(camera.distance <= 40.0);
    }

    #[test]
    fn orbit_camera_projects_unit_sphere_inside_clip_space() {
        let camera = OrbitCamera3D::default();
        let view_proj = camera.view_projection_col_major(1.0);
        // 列主序 -> 行主序，便于按行做矩阵乘法。
        let m = Mat4(view_proj).transpose();
        let transform = |p: [f32; 3]| -> [f32; 4] {
            let mut out = [0.0_f32; 4];
            for (row, cell) in out.iter_mut().enumerate() {
                *cell = m.0[row][0] * p[0] + m.0[row][1] * p[1] + m.0[row][2] * p[2] + m.0[row][3];
            }
            out
        };
        for point in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
        ] {
            let clip = transform(point);
            assert!(clip[3] > 0.0, "顶点 {point:?} 落在相机后方");
            let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
            assert!(
                ndc[0].abs() <= 1.0 + 1.0e-4 && ndc[1].abs() <= 1.0 + 1.0e-4,
                "顶点 {point:?} 超出视锥: {ndc:?}"
            );
            assert!(
                (0.0..=1.0).contains(&ndc[2]),
                "顶点 {point:?} 深度越界: {ndc:?}"
            );
        }
    }

    #[test]
    fn mesh_input_normalizes_into_unit_sphere() {
        let vertices = vec![
            MeshInputVertex {
                position: [2.0, 2.0, 2.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
            },
            MeshInputVertex {
                position: [4.0, 2.0, 2.0],
                normal: [1.0, 0.0, 0.0],
                uv: [1.0, 0.0],
            },
            MeshInputVertex {
                position: [2.0, 4.0, 2.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
            },
        ];
        let mesh = MeshInput::normalized(vertices, &[0, 1, 2], [3.0, 3.0, 3.0], 2.0);
        for vertex in &mesh.vertices {
            let len = (vertex.position[0].powi(2)
                + vertex.position[1].powi(2)
                + vertex.position[2].powi(2))
            .sqrt();
            assert!(len <= 1.0 + 1.0e-5, "顶点超出单位球: {len}");
        }
        assert_eq!(mesh.triangle_count(), 1);
        assert!(mesh.is_renderable());
    }

    #[test]
    fn empty_mesh_input_is_not_renderable() {
        let mesh = MeshInput {
            vertices: Vec::new(),
            indices: vec![0, 1, 2],
        };
        assert!(!mesh.is_renderable());
        assert_eq!(mesh.triangle_count(), 1);
    }

    #[test]
    fn viewer_3d_shader_contains_expected_entry_points() {
        assert!(VIEWER_3D_SHADER_WGSL.contains("fn vs_main"));
        assert!(VIEWER_3D_SHADER_WGSL.contains("fn fs_main"));
        assert!(VIEWER_3D_SHADER_WGSL.contains("view_proj"));
        assert!(VIEWER_3D_SHADER_WGSL.contains("mat4x4<f32>"));
        assert!(VIEWER_LINE_SHADER_WGSL.contains("fn vs_line"));
        assert!(VIEWER_LINE_SHADER_WGSL.contains("fn vs_wireframe"));
        assert!(VIEWER_LINE_SHADER_WGSL.contains("fn fs_line_color"));
        assert!(VIEWER_LINE_SHADER_WGSL.contains("fn fs_wireframe"));
        assert!(VIEWER_LINE_SHADER_WGSL.contains("clip.z = clip.z - 0.00025 * clip.w"));
    }

    #[test]
    fn wireframe_indices_deduplicate_edges_and_keep_high_poly_mesh() {
        // 两个共享对角线的三角形组成四边形：应去重为 5 条唯一边（10 个索引）。
        let quad = build_wireframe_indices(&[0, 1, 2, 0, 2, 3]);
        assert_eq!(quad.len(), 10);

        // 150x150 四边形网格 = 45,000 个三角形（超过旧版 40,000 上限），不得截断。
        let n = 150_u32;
        let stride = n + 1;
        let mut indices = Vec::with_capacity((n * n * 6) as usize);
        for row in 0..n {
            for col in 0..n {
                let i0 = row * stride + col;
                let i1 = i0 + 1;
                let i2 = i0 + stride;
                let i3 = i2 + 1;
                indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
            }
        }
        assert_eq!(indices.len() / 3, 45_000);
        let wire = build_wireframe_indices(&indices);
        // 唯一边数 = 横边 n*(n+1) + 竖边 n*(n+1) + 对角线 n*n = n*(3n+2)。
        let expected_edges = (n * (3 * n + 2)) as usize;
        assert_eq!(wire.len(), expected_edges * 2);
    }

    /// 最小同步执行器（wgpu 30 的 `request_adapter` / `request_device` 均为 Future）。
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut context) {
                std::task::Poll::Ready(value) => return value,
                std::task::Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    /// 无窗口设备（无可用 GPU 适配器时返回 `None`，测试自动跳过）。
    fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::all();
        let instance = wgpu::Instance::new(descriptor);
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .ok()?;
        block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("refcanvas-viewer3d-test"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .ok()
    }

    #[test]
    fn viewer_3d_renders_mesh_offscreen_when_gpu_available() {
        let Some((device, queue)) = headless_device() else {
            return;
        };
        let mut viewer = Viewer3D::new(device, queue);
        let mesh = MeshInput {
            vertices: vec![
                MeshInputVertex {
                    position: [-1.0, -1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                },
                MeshInputVertex {
                    position: [1.0, -1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 1.0],
                },
                MeshInputVertex {
                    position: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.5, 0.0],
                },
            ],
            indices: vec![0, 1, 2],
        };
        viewer.upload_mesh(1, &mesh).expect("upload mesh");
        assert!(viewer.has_mesh(1));
        assert_eq!(viewer.mesh_count(), 1);

        let image = viewer.render_offscreen(1, 64).expect("render offscreen");
        assert_eq!((image.width, image.height), (64, 64));
        assert_eq!(image.pixels.len(), 64 * 64 * 4);
        let lit = image
            .pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[0] as u32 + pixel[1] as u32 + pixel[2] as u32 > 150)
            .count();
        assert!(lit > 0, "离屏缩略图里应当有被照亮的模型像素");

        // 未上传的网格必须报错而不是 panic。
        assert!(matches!(
            viewer.render_offscreen(2, 64),
            Err(Viewer3DError::EmptyMesh)
        ));
        viewer.remove_mesh(1);
        assert!(!viewer.has_mesh(1));
    }
}
