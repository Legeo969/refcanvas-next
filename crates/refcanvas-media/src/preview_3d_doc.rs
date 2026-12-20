//! 3D 模型（glTF/GLB / OBJ / STL / FBX）与 PDF / 压缩包预览提取（对应执行计划书 M5-T1）。
//!
//! 本模块只做**纯 CPU 解析**，不触碰 GPU 与 SQLite（见执行计划书 3.2 节）：
//! - 3D 网格：`gltf` / `tobj` / `stl_io` / `ufbx` 解析为统一的 [`MeshData`]，交给
//!   `refcanvas-render` 的 3D 查看器做 MatCap 离屏缩略图与画布内旋转预览；
//! - PDF：`pdfium-render` 渲染首页缩略图与多页翻页预览；pdfium 动态库缺失时
//!   退回纯 Rust 页数统计（[`count_pdf_pages_fallback`]），不 panic、不阻塞；
//! - 压缩包：`zip` 读取内嵌预览图（优先 `preview` / `thumb` / `cover` 命名）。
//!
//! 所有解析入口均为同步阻塞函数，由调用方放进后台线程池执行。

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pdfium_render::prelude::{PdfRenderConfig, Pdfium, PdfiumError};
use thiserror::Error;

use crate::decode::{self, DecodedImage};

/// 文档 / 3D 缩略图默认长边（与抽屉卡片尺寸对齐）。
pub const DEFAULT_PREVIEW_EDGE: u32 = 512;
/// 单个网格允许的最大顶点数（防御损坏文件一次性吃爆内存；600 万唯一顶点配合索引复用可完整承载超千万三角面高模）。
pub const MAX_MESH_VERTICES: usize = 6_000_000;
/// 压缩包内嵌预览图允许的最大未压缩字节数。
pub const MAX_ZIP_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
/// pdfium 动态库路径环境变量（可指向目录或具体的 `pdfium.dll`）。
pub const PDFIUM_PATH_ENV: &str = "REFCANVAS_PDFIUM_PATH";

/// 预览提取错误。
#[derive(Debug, Error)]
pub enum PreviewError {
    /// 读取文件失败。
    #[error("读取 `{path}` 失败: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// 文件格式不在预览支持范围内。
    #[error("不支持的预览格式: {0}")]
    UnsupportedFormat(String),
    /// 3D 网格解析失败。
    #[error("解析 3D 模型失败: {0}")]
    Mesh(String),
    /// PDF 解析或渲染失败。
    #[error("解析 PDF 失败: {0}")]
    Pdf(String),
    /// 运行环境缺少 pdfium 动态库。
    #[error("缺少 pdfium 动态库（设置 {PDFIUM_PATH_ENV} 或把 pdfium.dll 放到可执行文件旁）: {0}")]
    PdfiumUnavailable(String),
    /// 压缩包解析失败。
    #[error("解析压缩包失败: {0}")]
    Zip(String),
    /// 图像解码失败。
    #[error(transparent)]
    Decode(#[from] decode::DecodeError),
}

/// 3D 模型格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeshFormat {
    /// 文本 glTF（`.gltf`）。
    Gltf,
    /// 二进制 glTF（`.glb`）。
    Glb,
    /// Wavefront OBJ。
    Obj,
    /// STL（ASCII / 二进制）。
    Stl,
    /// Autodesk FBX（ASCII / 二进制，通过 ufbx 原生解析）。
    Fbx,
}

impl MeshFormat {
    /// 按扩展名（忽略大小写）判断 3D 模型格式。
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match ext.as_str() {
            "gltf" => Some(Self::Gltf),
            "glb" => Some(Self::Glb),
            "obj" => Some(Self::Obj),
            "stl" => Some(Self::Stl),
            "fbx" => Some(Self::Fbx),
            _ => None,
        }
    }

    /// 格式名称（用于 UI 展示与错误上下文）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Gltf => "glTF",
            Self::Glb => "GLB",
            Self::Obj => "OBJ",
            Self::Stl => "STL",
            Self::Fbx => "FBX",
        }
    }
}

/// 统一的网格顶点布局（位置 / 法线 / UV）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshVertex {
    /// 顶点位置（模型空间）。
    pub position: [f32; 3],
    /// 顶点法线（单位向量）。
    pub normal: [f32; 3],
    /// 纹理坐标（缺失时为 `[0.0, 0.0]`）。
    pub uv: [f32; 2],
}

/// 网格轴对齐包围盒。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshBounds {
    /// 最小角。
    pub min: [f32; 3],
    /// 最大角。
    pub max: [f32; 3],
}

impl MeshBounds {
    /// 由顶点位置计算包围盒；空输入返回原点盒。
    pub fn from_positions(positions: impl IntoIterator<Item = [f32; 3]>) -> Option<Self> {
        let mut iter = positions
            .into_iter()
            .filter(|p| p.iter().all(|v| v.is_finite()));
        let first = iter.next()?;
        let mut bounds = Self {
            min: first,
            max: first,
        };
        for position in iter {
            for axis in 0..3 {
                bounds.min[axis] = bounds.min[axis].min(position[axis]);
                bounds.max[axis] = bounds.max[axis].max(position[axis]);
            }
        }
        Some(bounds)
    }

    /// 包围盒中心。
    pub fn center(&self) -> [f32; 3] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
            (self.min[2] + self.max[2]) * 0.5,
        ]
    }

    /// 三轴尺寸。
    pub fn extent(&self) -> [f32; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    /// 包围球半径（取最大边长的一半）。
    pub fn radius(&self) -> f32 {
        let extent = self.extent();
        extent[0].max(extent[1]).max(extent[2]) * 0.5
    }

    /// 是否全部为有限值。
    pub fn is_finite(&self) -> bool {
        self.min
            .iter()
            .chain(self.max.iter())
            .all(|v| v.is_finite())
    }
}

/// 解析后的 3D 网格数据（统一三角形列表）。
#[derive(Debug, Clone, PartialEq)]
pub struct MeshData {
    /// 展示名称（模型名或文件名）。
    pub name: String,
    /// 源格式。
    pub format: MeshFormat,
    /// 顶点列表。
    pub vertices: Vec<MeshVertex>,
    /// 三角形索引（每 3 个构成一个三角形）。
    pub indices: Vec<u32>,
    /// 顶点包围盒。
    pub bounds: MeshBounds,
}

impl MeshData {
    /// 顶点数。
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    /// 三角形数。
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// 是否没有任何三角形。
    pub fn is_empty(&self) -> bool {
        self.indices.len() < 3
    }

    /// 把模型居中并缩放到单位球内（`[-1, 1]`），供查看器做统一取景。
    pub fn normalize(&self) -> Self {
        let center = self.bounds.center();
        let radius = self.bounds.radius();
        let scale = if radius > f32::EPSILON {
            1.0 / radius
        } else {
            1.0
        };
        let vertices: Vec<MeshVertex> = self
            .vertices
            .iter()
            .map(|vertex| MeshVertex {
                position: [
                    (vertex.position[0] - center[0]) * scale,
                    (vertex.position[1] - center[1]) * scale,
                    (vertex.position[2] - center[2]) * scale,
                ],
                normal: vertex.normal,
                uv: vertex.uv,
            })
            .collect();
        let bounds = MeshBounds::from_positions(vertices.iter().map(|vertex| vertex.position))
            .unwrap_or(MeshBounds {
                min: [0.0, 0.0, 0.0],
                max: [0.0, 0.0, 0.0],
            });
        Self {
            name: self.name.clone(),
            format: self.format,
            vertices,
            indices: self.indices.clone(),
            bounds,
        }
    }
}

/// 按扩展名判断是否为可解析的 3D 模型。
pub fn is_mesh_path(path: &Path) -> bool {
    MeshFormat::from_path(path).is_some()
}

/// 按扩展名判断是否为 PDF。
pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

/// 按扩展名判断是否为压缩包。
pub fn is_archive_path(path: &Path) -> bool {
    path.extension()
        .map(|ext| {
            let ext = ext.to_string_lossy().to_ascii_lowercase();
            matches!(ext.as_str(), "zip" | "cbz")
        })
        .unwrap_or(false)
}

/// 预览来源大类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewSource {
    /// 普通图像（含 HDR / EXR）。
    Image,
    /// PDF 文档。
    Pdf,
    /// 压缩包（读取内嵌预览图）。
    Archive,
    /// 3D 模型（网格解析 + GPU 离屏渲染）。
    Model3D,
}

/// 按路径判断预览来源；无法识别时返回 `None`。
pub fn preview_source_for_path(path: &Path) -> Option<PreviewSource> {
    if is_mesh_path(path) {
        Some(PreviewSource::Model3D)
    } else if is_pdf_path(path) {
        Some(PreviewSource::Pdf)
    } else if is_archive_path(path) {
        Some(PreviewSource::Archive)
    } else if path.extension().is_some() {
        Some(PreviewSource::Image)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 3D 网格解析
// ---------------------------------------------------------------------------

/// 网格构建器：累加顶点 / 三角形并统计包围盒。
struct MeshBuilder {
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
}

impl MeshBuilder {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
        }
    }

    fn push_vertex(&mut self, position: [f32; 3], normal: [f32; 3], uv: [f32; 2]) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(MeshVertex {
            position,
            normal,
            uv,
        });
        index
    }

    fn push_triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend_from_slice(&[a, b, c]);
    }

    /// 追加一个带显式面法线的独立三角形（STL 等无共享顶点的格式）。
    fn push_flat_triangle(&mut self, positions: [[f32; 3]; 3], normal: Option<[f32; 3]>) {
        if positions.iter().flatten().any(|v| !v.is_finite()) {
            return;
        }
        let normal = normal
            .filter(|n| n.iter().all(|v| v.is_finite()) && length_squared(*n) > 1.0e-12)
            .unwrap_or_else(|| face_normal(positions[0], positions[1], positions[2]));
        let base = self.vertices.len() as u32;
        for position in positions {
            self.push_vertex(position, normal, [0.0, 0.0]);
        }
        self.push_triangle(base, base + 1, base + 2);
    }

    fn vertex_limit_reached(&self) -> bool {
        self.vertices.len() >= MAX_MESH_VERTICES
    }

    /// 收尾：补齐缺失法线、剔除越界索引并计算包围盒。
    fn finish(self, name: String, format: MeshFormat) -> Result<MeshData, PreviewError> {
        let mut vertices = self.vertices;
        if vertices.is_empty() {
            return Err(PreviewError::Mesh("模型不包含任何顶点".to_string()));
        }
        let vertex_count = vertices.len() as u32;
        let mut indices: Vec<u32> = self
            .indices
            .into_iter()
            .filter(|index| *index < vertex_count)
            .collect();
        indices.truncate(indices.len() / 3 * 3);
        if indices.len() < 3 {
            return Err(PreviewError::Mesh("模型不包含任何三角形".to_string()));
        }
        fill_missing_normals(&mut vertices, &indices);
        let bounds = MeshBounds::from_positions(vertices.iter().map(|v| v.position))
            .filter(MeshBounds::is_finite)
            .ok_or_else(|| PreviewError::Mesh("模型顶点坐标不是有限值".to_string()))?;
        Ok(MeshData {
            name,
            format,
            vertices,
            indices,
            bounds,
        })
    }
}

fn length_squared(v: [f32; 3]) -> f32 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = length_squared(v).sqrt();
    if len > 1.0e-8 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        fallback
    }
}

fn face_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    normalize_or(cross, [0.0, 0.0, 1.0])
}

/// 为法线为零的顶点按面积加权累加相邻面法线。
fn fill_missing_normals(vertices: &mut [MeshVertex], indices: &[u32]) {
    let mut accum = vec![[0.0_f32; 3]; vertices.len()];
    for triangle in indices.chunks_exact(3) {
        let (ia, ib, ic) = (
            triangle[0] as usize,
            triangle[1] as usize,
            triangle[2] as usize,
        );
        let (a, b, c) = (
            vertices[ia].position,
            vertices[ib].position,
            vertices[ic].position,
        );
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let weighted = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        for index in [ia, ib, ic] {
            accum[index][0] += weighted[0];
            accum[index][1] += weighted[1];
            accum[index][2] += weighted[2];
        }
    }
    for (vertex, sum) in vertices.iter_mut().zip(accum) {
        if length_squared(vertex.normal) <= 1.0e-12 {
            vertex.normal = normalize_or(sum, [0.0, 0.0, 1.0]);
        } else {
            vertex.normal = normalize_or(vertex.normal, [0.0, 0.0, 1.0]);
        }
    }
}

/// 加载 3D 模型（按扩展名分派到 glTF / OBJ / STL 解析器）。
pub fn load_mesh(path: &Path) -> Result<MeshData, PreviewError> {
    let format = MeshFormat::from_path(path).ok_or_else(|| {
        PreviewError::UnsupportedFormat(format!("不是受支持的 3D 模型: {}", path.display()))
    })?;
    match format {
        MeshFormat::Gltf | MeshFormat::Glb => load_gltf_mesh(path, format),
        MeshFormat::Obj => load_obj_mesh(path),
        MeshFormat::Stl => load_stl_mesh(path),
        MeshFormat::Fbx => load_fbx_mesh(path),
    }
}

fn mesh_display_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_string())
}

/// 解析 glTF / GLB（`gltf::import` 同时读取内嵌与外部 buffer）。
fn load_gltf_mesh(path: &Path, format: MeshFormat) -> Result<MeshData, PreviewError> {
    let (document, buffers, _images) = gltf::import(path)
        .map_err(|err| PreviewError::Mesh(format!("{}: {err}", format.label())))?;
    let mut builder = MeshBuilder::new();
    let mut name = mesh_display_name(path);
    let mut named = false;
    for mesh in document.meshes() {
        if !named && let Some(mesh_name) = mesh.name() {
            name = mesh_name.to_string();
            named = true;
        }
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = primitive.reader(|buffer| Some(buffers[buffer.index()].0.as_slice()));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            if positions.is_empty() || builder.vertex_limit_reached() {
                continue;
            }
            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .map(|iter| iter.collect())
                .unwrap_or_default();
            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|iter| iter.into_f32().collect())
                .unwrap_or_default();
            let base = builder.vertices.len() as u32;
            for (index, position) in positions.iter().enumerate() {
                let normal = normals.get(index).copied().unwrap_or([0.0, 0.0, 0.0]);
                let uv = uvs.get(index).copied().unwrap_or([0.0, 0.0]);
                builder.push_vertex(*position, normal, uv);
            }
            match reader.read_indices() {
                Some(indices) => {
                    let indices: Vec<u32> = indices.into_u32().collect();
                    for triangle in indices.chunks_exact(3) {
                        builder.push_triangle(
                            base + triangle[0],
                            base + triangle[1],
                            base + triangle[2],
                        );
                    }
                }
                None => {
                    for triangle in (0..positions.len() as u32)
                        .collect::<Vec<_>>()
                        .chunks_exact(3)
                    {
                        builder.push_triangle(
                            base + triangle[0],
                            base + triangle[1],
                            base + triangle[2],
                        );
                    }
                }
            }
        }
    }
    builder.finish(name, format)
}

/// 解析 Wavefront OBJ（`single_index` + `triangulate`，索引对位置/法线/UV 统一）。
fn load_obj_mesh(path: &Path) -> Result<MeshData, PreviewError> {
    let options = tobj::LoadOptions {
        single_index: true,
        triangulate: true,
        ..Default::default()
    };
    let (models, _materials) =
        tobj::load_obj(path, &options).map_err(|err| PreviewError::Mesh(format!("OBJ: {err}")))?;
    let mut builder = MeshBuilder::new();
    let mut name = mesh_display_name(path);
    let mut named = false;
    for model in &models {
        if !named && !model.name.is_empty() {
            name = model.name.clone();
            named = true;
        }
        let mesh = &model.mesh;
        let vertex_count = mesh.positions.len() / 3;
        if vertex_count == 0 || builder.vertex_limit_reached() {
            continue;
        }
        let base = builder.vertices.len() as u32;
        for index in 0..vertex_count {
            let position = [
                mesh.positions[index * 3],
                mesh.positions[index * 3 + 1],
                mesh.positions[index * 3 + 2],
            ];
            let normal = if mesh.normals.len() >= (index + 1) * 3 {
                [
                    mesh.normals[index * 3],
                    mesh.normals[index * 3 + 1],
                    mesh.normals[index * 3 + 2],
                ]
            } else {
                [0.0, 0.0, 0.0]
            };
            let uv = if mesh.texcoords.len() >= (index + 1) * 2 {
                [mesh.texcoords[index * 2], mesh.texcoords[index * 2 + 1]]
            } else {
                [0.0, 0.0]
            };
            builder.push_vertex(position, normal, uv);
        }
        for triangle in mesh.indices.chunks_exact(3) {
            builder.push_triangle(base + triangle[0], base + triangle[1], base + triangle[2]);
        }
    }
    builder.finish(name, MeshFormat::Obj)
}

/// 解析 STL（ASCII / 二进制由 `stl_io` 自动识别）。
fn load_stl_mesh(path: &Path) -> Result<MeshData, PreviewError> {
    let file = File::open(path).map_err(|source| PreviewError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let indexed =
        stl_io::read_stl(&mut reader).map_err(|err| PreviewError::Mesh(format!("STL: {err}")))?;
    let mut builder = MeshBuilder::new();
    for face in &indexed.faces {
        if builder.vertex_limit_reached() {
            break;
        }
        let mut positions = [[0.0_f32; 3]; 3];
        for (slot, vertex_index) in face.vertices.iter().enumerate() {
            let vertex = indexed.vertices.get(*vertex_index).ok_or_else(|| {
                PreviewError::Mesh(format!("STL 面引用了越界顶点 #{vertex_index}"))
            })?;
            positions[slot] = vertex.0;
        }
        builder.push_flat_triangle(positions, Some(face.normal.0));
    }
    builder.finish(mesh_display_name(path), MeshFormat::Stl)
}

/// 用于合并重复顶点的规范化位键（`-0.0` 归一到 `+0.0`，保留硬边法线与 UV 接缝）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct VertexKey {
    position: [u32; 3],
    normal: [u32; 3],
    uv: [u32; 2],
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else if value.is_nan() {
        f32::NAN.to_bits()
    } else {
        value.to_bits()
    }
}

fn vertex_key(position: [f32; 3], normal: [f32; 3], uv: [f32; 2]) -> VertexKey {
    VertexKey {
        position: [
            canonical_f32_bits(position[0]),
            canonical_f32_bits(position[1]),
            canonical_f32_bits(position[2]),
        ],
        normal: [
            canonical_f32_bits(normal[0]),
            canonical_f32_bits(normal[1]),
            canonical_f32_bits(normal[2]),
        ],
        uv: [canonical_f32_bits(uv[0]), canonical_f32_bits(uv[1])],
    }
}

/// 按规范化 `(position, normal, uv)` 位键去重的顶点索引表。
struct VertexDedup {
    map: HashMap<VertexKey, u32>,
}

impl VertexDedup {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            map: HashMap::with_capacity(capacity),
        }
    }

    /// 复用已有顶点索引，或在未达到 [`MAX_MESH_VERTICES`] 时写入新顶点。
    fn get_or_insert(
        &mut self,
        builder: &mut MeshBuilder,
        position: [f32; 3],
        normal: [f32; 3],
        uv: [f32; 2],
    ) -> Option<u32> {
        let key = vertex_key(position, normal, uv);
        if let Some(&id) = self.map.get(&key) {
            return Some(id);
        }
        if builder.vertex_limit_reached() {
            return None;
        }
        let id = builder.push_vertex(position, normal, uv);
        self.map.insert(key, id);
        Some(id)
    }
}

/// 3×3 线性变换对应的法线矩阵（逆转置 = 伴随矩阵转置 / 行列式）及镜像绕序标志。
#[derive(Debug, Clone, Copy)]
struct NormalTransform {
    /// 行主序 3×3 矩阵；奇异矩阵退化为原 3×3。
    m: [[f64; 3]; 3],
    /// 左上 3×3 行列式为负时，镜像节点需要翻转三角形绕序。
    flip_winding: bool,
}

impl NormalTransform {
    fn from_ufbx_matrix(mat: &ufbx::Matrix) -> Self {
        Self::from_rows([
            [mat.m00, mat.m01, mat.m02],
            [mat.m10, mat.m11, mat.m12],
            [mat.m20, mat.m21, mat.m22],
        ])
    }

    fn from_rows(r: [[f64; 3]; 3]) -> Self {
        let c00 = r[1][1] * r[2][2] - r[1][2] * r[2][1];
        let c01 = -(r[1][0] * r[2][2] - r[1][2] * r[2][0]);
        let c02 = r[1][0] * r[2][1] - r[1][1] * r[2][0];
        let c10 = -(r[0][1] * r[2][2] - r[0][2] * r[2][1]);
        let c11 = r[0][0] * r[2][2] - r[0][2] * r[2][0];
        let c12 = -(r[0][0] * r[2][1] - r[0][1] * r[2][0]);
        let c20 = r[0][1] * r[1][2] - r[0][2] * r[1][1];
        let c21 = -(r[0][0] * r[1][2] - r[0][2] * r[1][0]);
        let c22 = r[0][0] * r[1][1] - r[0][1] * r[1][0];
        let det = r[0][0] * c00 + r[0][1] * c01 + r[0][2] * c02;
        if det.abs() < 1.0e-12 {
            Self {
                m: r,
                flip_winding: false,
            }
        } else {
            let inv_det = 1.0 / det;
            Self {
                m: [
                    [c00 * inv_det, c01 * inv_det, c02 * inv_det],
                    [c10 * inv_det, c11 * inv_det, c12 * inv_det],
                    [c20 * inv_det, c21 * inv_det, c22 * inv_det],
                ],
                flip_winding: det < 0.0,
            }
        }
    }

    fn transform_normal(&self, n: [f64; 3]) -> [f32; 3] {
        let tn = [
            (self.m[0][0] * n[0] + self.m[0][1] * n[1] + self.m[0][2] * n[2]) as f32,
            (self.m[1][0] * n[0] + self.m[1][1] * n[1] + self.m[1][2] * n[2]) as f32,
            (self.m[2][0] * n[0] + self.m[2][1] * n[1] + self.m[2][2] * n[2]) as f32,
        ];
        normalize_or(tn, [0.0, 0.0, 0.0])
    }
}

/// 按是否镜像节点返回正确绕序的三角形索引。
fn orient_triangle(v0: u32, v1: u32, v2: u32, flip_winding: bool) -> (u32, u32, u32) {
    if flip_winding {
        (v0, v2, v1)
    } else {
        (v0, v1, v2)
    }
}

enum CornerResolve {
    Index(u32),
    Invalid,
    LimitReached,
}

/// 解析 Autodesk FBX（二进制 / ASCII，经 `ufbx` 原生解析，支持坐标轴统一、索引去重与专业三角化）。
fn load_fbx_mesh(path: &Path) -> Result<MeshData, PreviewError> {
    let bytes = std::fs::read(path).map_err(|source| PreviewError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let opts = ufbx::LoadOpts {
        target_axes: ufbx::axes_right_handed_y_up(),
        target_unit_meters: 1.0,
        generate_missing_normals: true,
        normalize_normals: true,
        ..Default::default()
    };
    let scene = ufbx::load_memory(&bytes, opts)
        .map_err(|err| PreviewError::Mesh(format!("FBX 解析失败: {}", err.description)))?;

    let mut builder = MeshBuilder::new();
    let mut name = mesh_display_name(path);
    let mut named = false;
    let mut tri_indices = Vec::new();
    let mut limit_reached = false;

    for node in &scene.nodes {
        if limit_reached || builder.vertex_limit_reached() {
            break;
        }
        let Some(mesh) = node.mesh.as_ref() else {
            continue;
        };
        if !mesh.vertex_position.exists || mesh.num_indices == 0 {
            continue;
        }
        if !named && !node.element.name.is_empty() {
            name = node.element.name.to_string();
            named = true;
        }
        let mat = &node.geometry_to_world;
        let normal_transform = NormalTransform::from_ufbx_matrix(mat);
        let has_normals = mesh.vertex_normal.exists;
        let has_uvs = mesh.vertex_uv.exists;

        // 仅在源网格确有索引复用时启用 raw_dedup 快路径，避免无索引三角汤（如 Hi3D/Tripo 导出）浪费大量哈希表内存。
        let use_raw_cache = mesh.vertex_position.values.len().saturating_mul(2) <= mesh.num_indices;
        let est_unique = if use_raw_cache {
            mesh.vertex_position.values.len()
        } else {
            mesh.num_indices / 4
        }
        .min(MAX_MESH_VERTICES);
        let mut raw_dedup: HashMap<(u32, u32, u32), u32> = if use_raw_cache {
            HashMap::with_capacity(est_unique)
        } else {
            HashMap::new()
        };
        let mut value_dedup = VertexDedup::with_capacity(est_unique);

        let min_tri_buf = mesh.max_face_triangles.max(1).saturating_mul(3);
        if tri_indices.len() < min_tri_buf {
            tri_indices.resize(min_tri_buf, 0);
        }

        let mut resolve_corner = |builder: &mut MeshBuilder, corner: usize| -> CornerResolve {
            let Some(&pos_idx) = mesh.vertex_position.indices.get(corner) else {
                return CornerResolve::Invalid;
            };
            let norm_idx = if has_normals {
                mesh.vertex_normal.indices.get(corner).copied().unwrap_or(0)
            } else {
                0
            };
            let uv_idx = if has_uvs {
                mesh.vertex_uv.indices.get(corner).copied().unwrap_or(0)
            } else {
                0
            };
            let raw_key = (pos_idx, norm_idx, uv_idx);
            if use_raw_cache && let Some(&cached) = raw_dedup.get(&raw_key) {
                return CornerResolve::Index(cached);
            }

            let Some(p) = mesh.vertex_position.values.get(pos_idx as usize) else {
                return CornerResolve::Invalid;
            };
            let pos = [
                (mat.m00 * p.x + mat.m01 * p.y + mat.m02 * p.z + mat.m03) as f32,
                (mat.m10 * p.x + mat.m11 * p.y + mat.m12 * p.z + mat.m13) as f32,
                (mat.m20 * p.x + mat.m21 * p.y + mat.m22 * p.z + mat.m23) as f32,
            ];
            if !pos.iter().all(|v| v.is_finite()) {
                return CornerResolve::Invalid;
            }
            let normal = if has_normals {
                mesh.vertex_normal
                    .values
                    .get(norm_idx as usize)
                    .map(|n| normal_transform.transform_normal([n.x, n.y, n.z]))
                    .unwrap_or([0.0, 0.0, 0.0])
            } else {
                [0.0, 0.0, 0.0]
            };
            let uv = if has_uvs {
                mesh.vertex_uv
                    .values
                    .get(uv_idx as usize)
                    .map(|t| {
                        let u = t.x as f32;
                        let v = t.y as f32;
                        if u.is_finite() && v.is_finite() {
                            [u, v]
                        } else {
                            [0.0, 0.0]
                        }
                    })
                    .unwrap_or([0.0, 0.0])
            } else {
                [0.0, 0.0]
            };

            let Some(id) = value_dedup.get_or_insert(builder, pos, normal, uv) else {
                return CornerResolve::LimitReached;
            };
            if use_raw_cache {
                raw_dedup.insert(raw_key, id);
            }
            CornerResolve::Index(id)
        };

        for face in &mesh.faces {
            if face.num_indices < 3 {
                continue;
            }
            let max_needed = (face.num_indices as usize - 2).saturating_mul(3);
            if tri_indices.len() < max_needed {
                tri_indices.resize(max_needed, 0);
            }
            let num_tris = ufbx::triangulate_face(&mut tri_indices, mesh, *face) as usize;
            let used = num_tris.saturating_mul(3).min(tri_indices.len());
            for tri in tri_indices[..used].chunks_exact(3) {
                let mut ids = [0_u32; 3];
                let mut skip_tri = false;
                for (slot, &corner) in tri.iter().enumerate() {
                    match resolve_corner(&mut builder, corner as usize) {
                        CornerResolve::Index(id) => ids[slot] = id,
                        CornerResolve::Invalid => {
                            skip_tri = true;
                            break;
                        }
                        CornerResolve::LimitReached => {
                            limit_reached = true;
                            break;
                        }
                    }
                }
                if limit_reached {
                    break;
                }
                if skip_tri {
                    continue;
                }
                let (a, b, c) =
                    orient_triangle(ids[0], ids[1], ids[2], normal_transform.flip_winding);
                builder.push_triangle(a, b, c);
            }
            if limit_reached {
                break;
            }
        }
    }

    builder.finish(name, MeshFormat::Fbx)
}

// ---------------------------------------------------------------------------
// PDF 预览
// ---------------------------------------------------------------------------

/// PDF 单页预览结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfPagePreview {
    /// 页码（0 起，已按页数夹紧）。
    pub page_index: u32,
    /// 文档总页数。
    pub page_count: u32,
    /// 渲染得到的 RGBA8 图像。
    pub image: DecodedImage,
}

/// 进程级 pdfium 实例（`Pdfium::bind_*` 只允许初始化一次，见 pdfium-render 文档）。
static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

/// pdfium 动态库是否可用（首次调用会尝试绑定）。
pub fn pdfium_available() -> bool {
    pdfium_instance().is_ok()
}

fn pdfium_instance() -> Result<&'static Pdfium, PreviewError> {
    let slot = PDFIUM.get_or_init(|| bind_pdfium().map_err(|err| err.to_string()));
    match slot {
        Ok(pdfium) => Ok(pdfium),
        Err(message) => Err(PreviewError::PdfiumUnavailable(message.clone())),
    }
}

/// 依次尝试：环境变量指定路径 -> 可执行文件同目录 -> 系统搜索路径。
fn bind_pdfium() -> Result<Pdfium, PdfiumError> {
    if let Some(configured) = std::env::var_os(PDFIUM_PATH_ENV) {
        let configured = PathBuf::from(configured);
        let library = if configured.is_dir() {
            Pdfium::pdfium_platform_library_name_at_path(&configured)
        } else {
            configured
        };
        if library.exists() {
            return Pdfium::bind_to_library(&library).map(Pdfium::new);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let library = Pdfium::pdfium_platform_library_name_at_path(dir);
        if library.exists()
            && let Ok(bindings) = Pdfium::bind_to_library(&library)
        {
            return Ok(Pdfium::new(bindings));
        }
    }
    Pdfium::bind_to_system_library().map(Pdfium::new)
}

/// 读取 PDF 页数：Windows 优先调用系统内置 WinRT `Windows.Data.Pdf`（免 DLL），否则尝试 pdfium / 纯 Rust 轻量统计。
pub fn pdf_page_count(path: &Path) -> Result<u32, PreviewError> {
    #[cfg(windows)]
    if let Ok(pages) = winrt_pdf::page_count(path) {
        return Ok(pages);
    }
    match pdfium_instance() {
        Ok(pdfium) => {
            let document = pdfium
                .load_pdf_from_file(path, None)
                .map_err(|err| PreviewError::Pdf(err.to_string()))?;
            Ok(document.pages().len().max(0) as u32)
        }
        Err(unavailable) => {
            let bytes = std::fs::read(path).map_err(|source| PreviewError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let pages = count_pdf_pages_fallback(&bytes);
            if pages == 0 {
                Err(unavailable)
            } else {
                Ok(pages)
            }
        }
    }
}

/// 纯 Rust 的 PDF 页数统计（统计 `/Type /Page` 对象，排除 `/Type /Pages`）。
///
/// 仅用于 pdfium 不可用时的 UI 占位；压缩对象流中的页面不会被计入。
pub fn count_pdf_pages_fallback(bytes: &[u8]) -> u32 {
    let mut count = 0_u32;
    let mut cursor = 0_usize;
    while let Some(position) = find_bytes(bytes, b"/Type", cursor) {
        let mut index = position + b"/Type".len();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if bytes[index..].starts_with(b"/Page") {
            let after = index + b"/Page".len();
            let next = bytes.get(after).copied().unwrap_or(b' ');
            if next != b's' && next != b'S' {
                count = count.saturating_add(1);
            }
        }
        cursor = position + 1;
    }
    count
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || haystack.len() - from < needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| offset + from)
}

/// 渲染 PDF 指定页为缩略图（`page_index` 越界时夹紧到最后一页）。
pub fn render_pdf_page(
    path: &Path,
    page_index: u32,
    target_edge: u32,
) -> Result<PdfPagePreview, PreviewError> {
    #[cfg(windows)]
    if let Ok(rendered) = winrt_pdf::render_page(path, page_index, target_edge) {
        return Ok(rendered);
    }
    let pdfium = pdfium_instance()?;
    let document = pdfium
        .load_pdf_from_file(path, None)
        .map_err(|err| PreviewError::Pdf(err.to_string()))?;
    let pages = document.pages();
    let page_count = pages.len().max(0) as u32;
    if page_count == 0 {
        return Err(PreviewError::Pdf("PDF 不包含任何页面".to_string()));
    }
    let index = page_index.min(page_count - 1);
    let page = pages
        .get(index as i32)
        .map_err(|err| PreviewError::Pdf(err.to_string()))?;
    let edge = target_edge.max(16) as i32;
    let config = if page.width().value >= page.height().value {
        PdfRenderConfig::new().set_target_width(edge)
    } else {
        PdfRenderConfig::new().set_target_height(edge)
    };
    let bitmap = page
        .render_with_config(&config)
        .map_err(|err| PreviewError::Pdf(err.to_string()))?;
    let width = bitmap.width().max(0) as u32;
    let height = bitmap.height().max(0) as u32;
    if width == 0 || height == 0 {
        return Err(PreviewError::Pdf(format!(
            "PDF 第 {} 页渲染尺寸非法: {width}x{height}",
            index + 1
        )));
    }
    let pixels = bitmap.as_rgba_bytes();
    let expected = width as usize * height as usize * 4;
    if pixels.len() < expected {
        return Err(PreviewError::Pdf(format!(
            "PDF 第 {} 页像素不足: {} < {expected}",
            index + 1,
            pixels.len()
        )));
    }
    Ok(PdfPagePreview {
        page_index: index,
        page_count,
        image: DecodedImage {
            width,
            height,
            pixels: pixels[..expected].to_vec(),
        },
    })
}

/// 渲染 PDF 首页缩略图（页数一并返回，供翻页预览使用）。
pub fn render_pdf_first_page(
    path: &Path,
    target_edge: u32,
) -> Result<PdfPagePreview, PreviewError> {
    render_pdf_page(path, 0, target_edge)
}

// ---------------------------------------------------------------------------
// 压缩包内嵌预览
// ---------------------------------------------------------------------------

/// 压缩包预览提取结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipPreview {
    /// 压缩包内的文件条目数（不含目录）。
    pub entry_count: usize,
    /// 被选中的内嵌预览图条目名；没有可用图片时为 `None`。
    pub preview_name: Option<String>,
    /// 解码后的内嵌预览图。
    pub image: Option<DecodedImage>,
}

/// 列出压缩包内的全部文件条目名。
pub fn zip_entry_names(path: &Path) -> Result<Vec<String>, PreviewError> {
    let mut archive = open_zip(path)?;
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| PreviewError::Zip(err.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        names.push(zip_entry_name(&entry)?);
    }
    Ok(names)
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<BufReader<File>>, PreviewError> {
    let file = File::open(path).map_err(|source| PreviewError::Io {
        path: path.display().to_string(),
        source,
    })?;
    zip::ZipArchive::new(BufReader::new(file)).map_err(|err| PreviewError::Zip(err.to_string()))
}

/// 读取压缩包条目名（zip 9.x 的 `name()` 返回 `Result`，此处统一转成错误类型）。
fn zip_entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Result<String, PreviewError> {
    entry
        .name()
        .map(|name| name.into_owned())
        .map_err(|err| PreviewError::Zip(err.to_string()))
}
fn zip_entry_score(name: &str) -> Option<i32> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("__macosx/") || lower.ends_with('/') {
        return None;
    }
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    let (stem, ext) = file_name.rsplit_once('.')?;
    if !matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif") {
        return None;
    }
    let mut score = 0;
    if stem.contains("preview") || stem.contains("thumb") || stem.contains("thumbnail") {
        score += 40;
    }
    if stem.contains("cover") || stem.contains("poster") || stem.contains("folder") {
        score += 30;
    }
    if stem == "preview" || stem == "thumb" || stem == "cover" {
        score += 20;
    }
    // 越靠近根目录越优先。
    score -= lower.matches('/').count() as i32 * 5;
    if ext == "jpg" || ext == "jpeg" {
        score += 2;
    }
    Some(score)
}

/// 提取压缩包内嵌预览图（自动挑选最像封面的图片条目）。
pub fn extract_zip_preview(path: &Path) -> Result<ZipPreview, PreviewError> {
    let mut archive = open_zip(path)?;
    let mut entry_count = 0_usize;
    let mut best: Option<(i32, usize, String)> = None;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| PreviewError::Zip(err.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        entry_count += 1;
        let name = zip_entry_name(&entry)?;
        if let Some(score) = zip_entry_score(&name)
            && best
                .as_ref()
                .is_none_or(|(best_score, ..)| score > *best_score)
        {
            best = Some((score, index, name));
        }
    }
    let Some((_, index, name)) = best else {
        return Ok(ZipPreview {
            entry_count,
            preview_name: None,
            image: None,
        });
    };
    let bytes = read_zip_entry(&mut archive, index)?;
    let image = decode::decode_bytes(&bytes)?;
    Ok(ZipPreview {
        entry_count,
        preview_name: Some(name),
        image: Some(image),
    })
}

fn read_zip_entry(
    archive: &mut zip::ZipArchive<BufReader<File>>,
    index: usize,
) -> Result<Vec<u8>, PreviewError> {
    let entry = archive
        .by_index(index)
        .map_err(|err| PreviewError::Zip(err.to_string()))?;
    if entry.size() > MAX_ZIP_PREVIEW_BYTES {
        return Err(PreviewError::Zip(format!(
            "内嵌预览图过大: {} 字节（上限 {MAX_ZIP_PREVIEW_BYTES}）",
            entry.size()
        )));
    }
    let mut bytes = Vec::new();
    entry
        .take(MAX_ZIP_PREVIEW_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|source| PreviewError::Io {
            path: "zip-entry".to_string(),
            source,
        })?;
    Ok(bytes)
}

/// 从内存字节读取压缩包内嵌预览（供测试与不落盘场景使用）。
pub fn extract_zip_preview_from_bytes(bytes: &[u8]) -> Result<ZipPreview, PreviewError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| PreviewError::Zip(err.to_string()))?;
    let mut entry_count = 0_usize;
    let mut best: Option<(i32, usize, String)> = None;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| PreviewError::Zip(err.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        entry_count += 1;
        let name = zip_entry_name(&entry)?;
        if let Some(score) = zip_entry_score(&name)
            && best
                .as_ref()
                .is_none_or(|(best_score, ..)| score > *best_score)
        {
            best = Some((score, index, name));
        }
    }
    let Some((_, index, name)) = best else {
        return Ok(ZipPreview {
            entry_count,
            preview_name: None,
            image: None,
        });
    };
    let entry = archive
        .by_index(index)
        .map_err(|err| PreviewError::Zip(err.to_string()))?;
    if entry.size() > MAX_ZIP_PREVIEW_BYTES {
        return Err(PreviewError::Zip(format!(
            "内嵌预览图过大: {} 字节",
            entry.size()
        )));
    }
    let mut image_bytes = Vec::new();
    entry
        .take(MAX_ZIP_PREVIEW_BYTES)
        .read_to_end(&mut image_bytes)
        .map_err(|source| PreviewError::Io {
            path: name.clone(),
            source,
        })?;
    let image = decode::decode_bytes(&image_bytes)?;
    Ok(ZipPreview {
        entry_count,
        preview_name: Some(name),
        image: Some(image),
    })
}

/// 通用文档 / 图像预览入口：PDF 首页、压缩包内嵌图、其余按普通图像解码。
pub fn render_document_preview(
    path: &Path,
    target_edge: u32,
) -> Result<DecodedImage, PreviewError> {
    match preview_source_for_path(path) {
        Some(PreviewSource::Pdf) => {
            let preview = render_pdf_first_page(path, target_edge)?;
            Ok(decode::thumbnail(&preview.image, target_edge))
        }
        Some(PreviewSource::Archive) => {
            let preview = extract_zip_preview(path)?;
            match preview.image {
                Some(image) => Ok(decode::thumbnail(&image, target_edge)),
                None => Err(PreviewError::UnsupportedFormat(format!(
                    "压缩包内没有可预览的图片: {}",
                    path.display()
                ))),
            }
        }
        Some(PreviewSource::Model3D) => Err(PreviewError::UnsupportedFormat(format!(
            "3D 模型需要 GPU 离屏渲染（refcanvas-render::viewer_3d）: {}",
            path.display()
        ))),
        _ => Ok(decode::decode_thumbnail(path, target_edge)?),
    }
}

/// 从可寻址读取器解析 STL（供流式 / 内存测试使用）。
pub fn load_stl_from_reader<R: Read + Seek>(
    reader: &mut R,
    name: impl Into<String>,
) -> Result<MeshData, PreviewError> {
    let indexed =
        stl_io::read_stl(reader).map_err(|err| PreviewError::Mesh(format!("STL: {err}")))?;
    let mut builder = MeshBuilder::new();
    for face in &indexed.faces {
        if builder.vertex_limit_reached() {
            break;
        }
        let mut positions = [[0.0_f32; 3]; 3];
        for (slot, vertex_index) in face.vertices.iter().enumerate() {
            let vertex = indexed.vertices.get(*vertex_index).ok_or_else(|| {
                PreviewError::Mesh(format!("STL 面引用了越界顶点 #{vertex_index}"))
            })?;
            positions[slot] = vertex.0;
        }
        builder.push_flat_triangle(positions, Some(face.normal.0));
    }
    builder.finish(name.into(), MeshFormat::Stl)
}

#[cfg(windows)]
mod winrt_pdf {
    use std::path::Path;

    use windows::Data::Pdf::PdfDocument;
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};

    use super::{PdfPagePreview, PreviewError};
    use crate::decode;

    fn load_doc(path: &Path) -> Result<PdfDocument, PreviewError> {
        let bytes = std::fs::read(path).map_err(|source| PreviewError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let stream = InMemoryRandomAccessStream::new()
            .map_err(|e| PreviewError::Pdf(format!("创建 WinRT 内存流失败: {e}")))?;
        let writer = DataWriter::CreateDataWriter(&stream)
            .map_err(|e| PreviewError::Pdf(format!("创建 WinRT DataWriter 失败: {e}")))?;
        writer
            .WriteBytes(&bytes)
            .map_err(|e| PreviewError::Pdf(format!("写入 PDF 流失败: {e}")))?;
        writer
            .StoreAsync()
            .and_then(|op| op.join())
            .map_err(|e| PreviewError::Pdf(format!("提交 PDF 内存流失败: {e}")))?;
        writer
            .FlushAsync()
            .and_then(|op| op.join())
            .map_err(|e| PreviewError::Pdf(format!("刷新 PDF 内存流失败: {e}")))?;
        stream
            .Seek(0)
            .map_err(|e| PreviewError::Pdf(format!("重置 PDF 流指针失败: {e}")))?;
        PdfDocument::LoadFromStreamAsync(&stream)
            .and_then(|op| op.join())
            .map_err(|e| PreviewError::Pdf(format!("Windows 原生 PDF 解析失败: {e}")))
    }

    pub fn page_count(path: &Path) -> Result<u32, PreviewError> {
        let doc = load_doc(path)?;
        doc.PageCount()
            .map_err(|e| PreviewError::Pdf(format!("读取 PDF 页数失败: {e}")))
    }

    pub fn render_page(
        path: &Path,
        page_index: u32,
        target_edge: u32,
    ) -> Result<PdfPagePreview, PreviewError> {
        let doc = load_doc(path)?;
        let total = doc
            .PageCount()
            .map_err(|e| PreviewError::Pdf(format!("读取 PDF 页数失败: {e}")))?;
        if total == 0 {
            return Err(PreviewError::Pdf("PDF 不包含任何页面".to_string()));
        }
        let clamped = page_index.min(total - 1);
        let page = doc
            .GetPage(clamped)
            .map_err(|e| PreviewError::Pdf(format!("读取 PDF 第 {} 页失败: {e}", clamped + 1)))?;
        let out_stream = InMemoryRandomAccessStream::new()
            .map_err(|e| PreviewError::Pdf(format!("创建 PDF 输出流失败: {e}")))?;
        page.RenderToStreamAsync(&out_stream)
            .and_then(|op| op.join())
            .map_err(|e| PreviewError::Pdf(format!("Windows 原生渲染 PDF 页面失败: {e}")))?;
        let size = out_stream
            .Size()
            .map_err(|e| PreviewError::Pdf(format!("读取 PDF 渲染图像大小失败: {e}")))?
            as u32;
        if size == 0 {
            return Err(PreviewError::Pdf("Windows PDF 渲染返回空图像".to_string()));
        }
        let input = out_stream
            .GetInputStreamAt(0)
            .map_err(|e| PreviewError::Pdf(format!("读取 PDF 输出流失败: {e}")))?;
        let reader = DataReader::CreateDataReader(&input)
            .map_err(|e| PreviewError::Pdf(format!("创建 DataReader 失败: {e}")))?;
        reader
            .LoadAsync(size)
            .and_then(|op| op.join())
            .map_err(|e| PreviewError::Pdf(format!("加载 PDF 渲染字节失败: {e}")))?;
        let mut img_bytes = vec![0u8; size as usize];
        reader
            .ReadBytes(&mut img_bytes)
            .map_err(|e| PreviewError::Pdf(format!("拷贝 PDF 渲染字节失败: {e}")))?;
        let decoded = decode::decode_bytes(&img_bytes)?;
        let image = decode::fit_within(&decoded, target_edge.max(64));
        Ok(PdfPagePreview {
            page_index: clamped,
            page_count: total,
            image,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{encode_png, gradient_rgb};
    use std::io::Write;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-media-m5-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// 一个最简单的四面体 OBJ（4 顶点、4 三角形）。
    const TETRA_OBJ: &str = "\
o tetra
v 0.0 0.0 0.0
v 1.0 0.0 0.0
v 0.0 1.0 0.0
v 0.0 0.0 1.0
f 1 2 3
f 1 2 4
f 1 3 4
f 2 3 4
";

    #[test]
    fn mesh_format_detection_is_case_insensitive() {
        assert_eq!(
            MeshFormat::from_path(Path::new("a.glb")),
            Some(MeshFormat::Glb)
        );
        assert_eq!(
            MeshFormat::from_path(Path::new("B.OBJ")),
            Some(MeshFormat::Obj)
        );
        assert_eq!(
            MeshFormat::from_path(Path::new("c.STL")),
            Some(MeshFormat::Stl)
        );
        assert_eq!(MeshFormat::from_path(Path::new("d.png")), None);
        assert_eq!(MeshFormat::Glb.label(), "GLB");
    }

    #[test]
    fn preview_source_matches_extensions() {
        assert_eq!(
            preview_source_for_path(Path::new("a.glb")),
            Some(PreviewSource::Model3D)
        );
        assert_eq!(
            preview_source_for_path(Path::new("a.pdf")),
            Some(PreviewSource::Pdf)
        );
        assert_eq!(
            preview_source_for_path(Path::new("a.zip")),
            Some(PreviewSource::Archive)
        );
        assert_eq!(
            preview_source_for_path(Path::new("a.png")),
            Some(PreviewSource::Image)
        );
        assert_eq!(preview_source_for_path(Path::new("noext")), None);
    }

    #[test]
    fn obj_mesh_loads_with_bounds_and_filled_normals() {
        let dir = temp_dir("obj");
        let path = dir.join("tetra.obj");
        std::fs::write(&path, TETRA_OBJ).expect("write obj");

        let mesh = load_mesh(&path).expect("load obj");
        assert_eq!(mesh.format, MeshFormat::Obj);
        assert_eq!(mesh.vertex_count(), 4);
        assert_eq!(mesh.triangle_count(), 4);
        assert_eq!(mesh.bounds.min, [0.0, 0.0, 0.0]);
        assert_eq!(mesh.bounds.max, [1.0, 1.0, 1.0]);
        assert!((mesh.bounds.radius() - 0.5).abs() < 1.0e-6);
        // OBJ 没有法线：必须自动补齐为单位向量。
        for vertex in &mesh.vertices {
            let len = length_squared(vertex.normal).sqrt();
            assert!((len - 1.0).abs() < 1.0e-4, "normal not unit: {len}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stl_mesh_loads_and_normalizes_into_unit_sphere() {
        let dir = temp_dir("stl");
        let path = dir.join("cube.stl");
        let stl = "\
solid cube
facet normal 0 0 1
  outer loop
    vertex 0 0 0
    vertex 2 0 0
    vertex 0 2 0
  endloop
endfacet
facet normal 0 0 -1
  outer loop
    vertex 0 0 0
    vertex 0 2 0
    vertex 2 0 0
  endloop
endfacet
endsolid cube
";
        std::fs::write(&path, stl).expect("write stl");

        let mesh = load_mesh(&path).expect("load stl");
        assert_eq!(mesh.format, MeshFormat::Stl);
        assert_eq!(mesh.triangle_count(), 2);
        assert_eq!(mesh.vertex_count(), 6, "STL 无共享顶点，每个面 3 个");
        assert_eq!(mesh.bounds.max, [2.0, 2.0, 0.0]);

        let normalized = mesh.normalize();
        assert!(normalized.bounds.radius() <= 1.0 + 1.0e-5);
        assert!(normalized.bounds.radius() >= 1.0 - 1.0e-5);
        let center = normalized.bounds.center();
        for axis in center {
            assert!(axis.abs() < 1.0e-5, "center must be origin: {center:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 手工拼一个最小 GLB（单个三角形，POSITION + 索引）。
    fn minimal_glb() -> Vec<u8> {
        let json = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"name":"tri","primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"byteLength":44}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},{"buffer":0,"byteOffset":36,"byteLength":6,"target":34963}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0.0,0.0,0.0],"max":[1.0,1.0,0.0]},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]}"#;
        let mut json_bytes = json.as_bytes().to_vec();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }
        let mut bin = Vec::new();
        for value in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&value.to_le_bytes());
        }
        for index in [0_u16, 1, 2] {
            bin.extend_from_slice(&index.to_le_bytes());
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }

        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2_u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"BIN\0");
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn glb_mesh_loads_with_name_and_single_triangle() {
        let dir = temp_dir("glb");
        let path = dir.join("triangle.glb");
        std::fs::write(&path, minimal_glb()).expect("write glb");

        let mesh = load_mesh(&path).expect("load glb");
        assert_eq!(mesh.format, MeshFormat::Glb);
        assert_eq!(mesh.name, "tri");
        assert_eq!(mesh.triangle_count(), 1);
        assert_eq!(mesh.vertex_count(), 3);
        assert_eq!(mesh.indices, vec![0, 1, 2]);
        assert_eq!(mesh.bounds.max, [1.0, 1.0, 0.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_mesh_extension_reports_error() {
        let err = load_mesh(Path::new("model.blend")).expect_err("blend 不在 3D 网格支持范围");
        assert!(matches!(err, PreviewError::UnsupportedFormat(_)));
    }

    #[test]
    fn empty_obj_reports_mesh_error() {
        let dir = temp_dir("empty-obj");
        let path = dir.join("empty.obj");
        std::fs::write(&path, "o empty\n").expect("write obj");
        let err = load_mesh(&path).expect_err("empty obj");
        assert!(matches!(err, PreviewError::Mesh(_)), "got {err:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_page_fallback_counts_only_page_objects() {
        let pdf = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 2 >> endobj\n\
2 0 obj << /Type /Page /Parent 1 0 R >> endobj\n\
3 0 obj << /Type /Page /Parent 1 0 R >> endobj\n%%EOF";
        assert_eq!(count_pdf_pages_fallback(pdf), 2);
        assert_eq!(count_pdf_pages_fallback(b"not a pdf"), 0);
    }

    /// 最小可用的两页 PDF（未压缩，供页数统计与 pdfium 渲染测试使用）。
    fn minimal_pdf(pages: usize) -> Vec<u8> {
        let mut objects: Vec<String> = Vec::new();
        objects.push("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string());
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 4 + i * 2)).collect();
        objects.push(format!(
            "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {pages} >>\nendobj\n",
            kids.join(" ")
        ));
        objects.push(
            "3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
        );
        for page in 0..pages {
            let page_obj = 4 + page * 2;
            let content_obj = page_obj + 1;
            objects.push(format!(
                "{page_obj} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {content_obj} 0 R /Resources << /Font << /F1 3 0 R >> >> >>\nendobj\n"
            ));
            let stream = format!("BT /F1 24 Tf 20 40 Td (page {}) Tj ET", page + 1);
            objects.push(format!(
                "{content_obj} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
                stream.len()
            ));
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.7\n");
        for object in &objects {
            out.extend_from_slice(object.as_bytes());
        }
        out.extend_from_slice(b"trailer\n<< /Root 1 0 R /Size 4 >>\n%%EOF\n");
        out
    }

    #[test]
    fn minimal_pdf_is_counted_and_pdfium_absence_is_graceful() {
        let dir = temp_dir("pdf");
        let path = dir.join("two-pages.pdf");
        std::fs::write(&path, minimal_pdf(2)).expect("write pdf");

        let bytes = std::fs::read(&path).expect("read pdf");
        assert_eq!(count_pdf_pages_fallback(&bytes), 2);

        // 有无 pdfium 都必须给出明确结果，绝不 panic。
        match render_pdf_first_page(&path, 128) {
            Ok(preview) => {
                assert_eq!(preview.page_count, 2);
                assert_eq!(preview.page_index, 0);
                assert!(preview.image.width > 0 && preview.image.height > 0);
                assert_eq!(
                    preview.image.pixels.len(),
                    (preview.image.width * preview.image.height * 4) as usize
                );
            }
            Err(PreviewError::PdfiumUnavailable(_)) => {}
            Err(other) => panic!("unexpected pdf error: {other:?}"),
        }
        match pdf_page_count(&path) {
            Ok(count) => assert_eq!(count, 2),
            Err(PreviewError::PdfiumUnavailable(_)) => {}
            Err(other) => panic!("unexpected page count error: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn zip_with_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, bytes) in entries {
                writer.start_file(*name, options).expect("start file");
                writer.write_all(bytes).expect("write entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn zip_preview_prefers_named_thumbnail_entry() {
        let dir = temp_dir("zip");
        let path = dir.join("pack.zip");
        let preview = encode_png(&gradient_rgb(48, 32)).expect("encode preview");
        let other = encode_png(&gradient_rgb(16, 16)).expect("encode other");
        let bytes = zip_with_entries(&[
            ("notes.txt", b"hello"),
            ("misc/random.png", other.as_slice()),
            ("preview.png", preview.as_slice()),
        ]);
        std::fs::write(&path, &bytes).expect("write zip");

        let names = zip_entry_names(&path).expect("entry names");
        assert_eq!(names.len(), 3);

        let result = extract_zip_preview(&path).expect("extract preview");
        assert_eq!(result.entry_count, 3);
        assert_eq!(result.preview_name.as_deref(), Some("preview.png"));
        let image = result.image.expect("preview image");
        assert_eq!((image.width, image.height), (48, 32));

        // 内存版本与磁盘版本结果一致。
        let from_bytes = extract_zip_preview_from_bytes(&bytes).expect("extract from bytes");
        assert_eq!(from_bytes.preview_name, result.preview_name);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_without_images_has_no_preview() {
        let bytes = zip_with_entries(&[("readme.md", b"# nothing"), ("data.bin", &[1, 2, 3])]);
        let preview = extract_zip_preview_from_bytes(&bytes).expect("extract");
        assert_eq!(preview.entry_count, 2);
        assert!(preview.preview_name.is_none());
        assert!(preview.image.is_none());
    }

    #[test]
    fn document_preview_routes_images_and_rejects_3d() {
        let dir = temp_dir("doc-route");
        let png = dir.join("shot.png");
        std::fs::write(&png, encode_png(&gradient_rgb(64, 48)).expect("encode"))
            .expect("write png");
        let image = render_document_preview(&png, 32).expect("image preview");
        assert_eq!(image.width, 32);

        let glb = dir.join("mesh.glb");
        std::fs::write(&glb, minimal_glb()).expect("write glb");
        let err = render_document_preview(&glb, 64).expect_err("3d needs gpu");
        assert!(matches!(err, PreviewError::UnsupportedFormat(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn max_mesh_vertices_allows_high_poly_indexed_meshes() {
        assert_eq!(MAX_MESH_VERTICES, 6_000_000);
    }

    #[test]
    fn vertex_dedup_merges_identical_and_signed_zero_while_preserving_splits() {
        let mut builder = MeshBuilder::new();
        let mut dedup = VertexDedup::with_capacity(8);

        let a = dedup
            .get_or_insert(&mut builder, [1.0, 0.0, -0.0], [0.0, 1.0, 0.0], [0.5, -0.0])
            .expect("insert a");
        let b = dedup
            .get_or_insert(&mut builder, [1.0, -0.0, 0.0], [0.0, 1.0, -0.0], [0.5, 0.0])
            .expect("insert b");
        assert_eq!(a, b, "-0.0 与 +0.0 必须视为同一个顶点");

        // 相同位置与 UV 但不同法线（硬边）：不得合并。
        let c = dedup
            .get_or_insert(&mut builder, [1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.0])
            .expect("insert c");
        assert_ne!(a, c);

        // 相同位置与法线但不同 UV（UV 接缝）：不得合并。
        let d = dedup
            .get_or_insert(&mut builder, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.25, 0.0])
            .expect("insert d");
        assert_ne!(a, d);
        assert_ne!(c, d);

        assert_eq!(builder.vertices.len(), 3);
    }

    #[test]
    fn normal_transform_uses_inverse_transpose_and_detects_mirror() {
        // 非均匀缩放：diag(2, 1, 1) -> (M^-1)^T 把 (1, 1, 0) 映射为正交于切线 M(1, -1, 0)=(2, -1, 0) 的方向。
        let scale = NormalTransform::from_rows([[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(!scale.flip_winding);
        let n_scale = scale.transform_normal([1.0, 1.0, 0.0]);
        let tangent = [2.0_f32, -1.0, 0.0];
        let dot = n_scale[0] * tangent[0] + n_scale[1] * tangent[1] + n_scale[2] * tangent[2];
        assert!(dot.abs() < 1.0e-5, "法线必须正交于变换后切线: dot={dot}");

        // 剪切矩阵：[[1, 1, 0], [0, 1, 0], [0, 0, 1]]，原法线 (1,0,0) 应变为 normalize(1,-1,0)。
        let shear = NormalTransform::from_rows([[1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(!shear.flip_winding);
        let n_shear = shear.transform_normal([1.0, 0.0, 0.0]);
        let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
        assert!((n_shear[0] - inv_sqrt2).abs() < 1.0e-5);
        assert!((n_shear[1] + inv_sqrt2).abs() < 1.0e-5);
        assert!(n_shear[2].abs() < 1.0e-5);

        // 单轴镜像：diag(-1, 1, 1)，行列式为负，flip_winding=true，且法线 (1,0,0)->(-1,0,0)、(0,1,0)->(0,1,0)。
        let mirror =
            NormalTransform::from_rows([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(mirror.flip_winding);
        assert_eq!(mirror.transform_normal([1.0, 0.0, 0.0]), [-1.0, 0.0, 0.0]);
        assert_eq!(mirror.transform_normal([0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);

        // 奇异矩阵退回原 3×3，不翻转绕序。
        let singular =
            NormalTransform::from_rows([[1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(!singular.flip_winding);
        assert_eq!(singular.transform_normal([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn orient_triangle_flips_winding_only_for_mirrored_nodes() {
        assert_eq!(orient_triangle(1, 2, 3, false), (1, 2, 3));
        assert_eq!(orient_triangle(1, 2, 3, true), (1, 3, 2));
    }
}
