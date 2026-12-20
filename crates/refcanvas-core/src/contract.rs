//! 跨模块冻结契约（对应执行计划书第 4 节）。
//!
//! 本模块中所有类型一经冻结，后续里程碑仅允许在其上增量追加；
//! 禁止修改既有字段语义、变体名或类型签名。
//!
//! 线程模型约定：主线程通过 `crossbeam-channel` 发送 [`BackendCommand`]，
//! 后台 Worker 回传不可变的 [`BackendEvent`]；渲染线程每帧 `try_recv()` 批量非阻塞消费。

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// 资产（磁盘文件、序列、便签等）的强类型唯一标识，禁止裸传 `u64` 混淆。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetId(pub u64);

/// 白板画布条目的强类型唯一标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BoardItemId(pub u64);

/// 单次后台请求的关联标识（不落盘、不序列化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "asset#{}", self.0)
    }
}

impl fmt::Display for BoardItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "item#{}", self.0)
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "req#{}", self.0)
    }
}

/// 主线程 -> 后台 Worker 指令。
#[derive(Debug, Clone, PartialEq)]
pub enum BackendCommand {
    /// 扫描目录并增量入库。
    ScanDirectory {
        /// 扫描根目录。
        root: PathBuf,
        /// 是否递归子目录。
        recursive: bool,
    },
    /// 请求生成缩略图。
    RequestThumbnail {
        /// 请求关联标识。
        req_id: RequestId,
        /// 目标资产。
        asset_id: AssetId,
        /// 缩略图目标长边像素数。
        target_edge: u32,
    },
    /// 请求原图或指定 Tile 区域。
    RequestFullOrTile {
        /// 请求关联标识。
        req_id: RequestId,
        /// 目标资产。
        asset_id: AssetId,
        /// 分块矩形 `[x, y, width, height]`（源图像素坐标）；`None` 表示整图。
        tile_rect: Option<[u32; 4]>,
    },
    /// 取消尚未开始执行的请求。
    CancelRequests {
        /// 待取消的请求标识列表。
        req_ids: Vec<RequestId>,
    },
    /// 基于参考图拟合仿色 LUT。
    ComputeColorMatch {
        /// 请求关联标识。
        req_id: RequestId,
        /// 待仿色的源资产。
        source: AssetId,
        /// 作为目标的参考资产。
        reference: AssetId,
        /// LUT 立方体边长（33 或 65）。
        lut_size: u32,
    },
    /// 将 LUT 数据导出为 `.cube` 文件。
    ExportCubeLut {
        /// 导出路径。
        path: PathBuf,
        /// LUT 立方体边长。
        lut_size: u32,
        /// 按 R 最慢、B 最快顺序排列的 LUT 采样值。
        data: Vec<[f32; 3]>,
    },
    /// 运行经 sha256 校验的本地脚本。
    RunLocalScript {
        /// 脚本路径。
        script_path: PathBuf,
        /// 期望的脚本 SHA-256（小写十六进制）。
        expected_sha256: String,
        /// 超时毫秒数，超时后连同进程树一并终止。
        timeout_ms: u64,
    },
}

/// 后台 Worker -> 主线程的不可变事件（渲染线程每帧 `try_recv()` 批量消费）。
#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    /// 扫描进度心跳。
    ScanProgress {
        /// 已遍历的磁盘条目数。
        scanned: usize,
        /// 已入库的资产数。
        indexed: usize,
    },
    /// 某目录的索引已更新（新增/修改/删除已入库）。
    DirectoryUpdated {
        /// 发生变更的根目录。
        root: PathBuf,
    },
    /// 图像像素解码完成。
    DecodedImageReady {
        /// 请求关联标识。
        req_id: RequestId,
        /// 对应资产。
        asset_id: AssetId,
        /// 像素宽度。
        width: u32,
        /// 像素高度。
        height: u32,
        /// 是否为 HDR 线性数据。
        is_hdr: bool,
        /// SDR 为 RGBA8，HDR 为 RGBA16F 线性字节流。
        pixels: Arc<[u8]>,
        /// 对应的分块矩形（整图时为 `None`）。
        tile_rect: Option<[u32; 4]>,
    },
    /// 仿色 LUT 拟合完成。
    ColorMatchReady {
        /// 请求关联标识。
        req_id: RequestId,
        /// LUT 立方体边长。
        lut_size: u32,
        /// 按 R 最慢、B 最快顺序排列的 LUT 采样值。
        lut_rgb: Arc<[[f32; 3]]>,
    },
    /// 显示器 HDR 状态或 SDR 白点倍率发生变化。
    DisplayHdrChanged {
        /// 显示器是否处于 HDR 模式。
        is_hdr: bool,
        /// Windows「SDR 内容亮度」对应的白点倍率（`sdr_white_nits / 80.0`）。
        sdr_white_level_multiplier: f32,
        /// 显示器峰值亮度（nits）。
        max_luminance_nits: f32,
    },
    /// 后台错误（不中断 Worker，由 UI 决定是否提示）。
    BackendError {
        /// 出错的上下文标识（模块/阶段）。
        context: String,
        /// 错误详情。
        message: String,
    },
}

/// 相机阻尼模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CameraDampingMode {
    /// 丝滑弹簧插值（PureRef 手感）。
    #[default]
    SpringSmooth,
    /// 零阻尼瞬时响应（精确对位场景）。
    InstantZeroDamping,
}

/// 相机变换：`pan` 为世界空间平移量（世界像素），`zoom` 为世界到屏幕的缩放倍率，
/// `viewport` 为视口尺寸（逻辑像素 `[宽, 高]`）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraTransform {
    /// 世界空间平移量 `[x, y]`。
    pub pan: [f32; 2],
    /// 世界到屏幕的缩放倍率（默认 `1.0`）。
    pub zoom: f32,
    /// 视口尺寸 `[宽, 高]`（逻辑像素）。
    pub viewport: [f32; 2],
}

impl Default for CameraTransform {
    fn default() -> Self {
        Self {
            pan: [0.0, 0.0],
            zoom: 1.0,
            viewport: [0.0, 0.0],
        }
    }
}

/// 视口内单个白板条目的渲染描述。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardItemRenderDesc {
    /// 白板条目标识。
    pub item_id: BoardItemId,
    /// 条目引用的资产标识。
    pub asset_id: AssetId,
    /// 世界坐标下的条目中心点 `[x, y]`。
    pub position: [f32; 2],
    /// 绕中心点的旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放 `[sx, sy]`。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`，完整显示时为 `[0.0, 0.0, 1.0, 1.0]`。
    pub crop_uv: [f32; 4],
    /// 透明度（`0.0`–`1.0`）。
    pub opacity: f32,
    /// 是否启用仿色 LUT。
    pub lut_enabled: bool,
    /// 分屏线位置（屏幕逻辑像素 x 坐标）；`None` 表示不分屏。
    pub split_x: Option<f32>,
}

/// 磁吸辅助线方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SnapGuideAxis {
    /// 垂直辅助线（固定 x，沿 y 延伸）。
    Vertical,
    /// 水平辅助线（固定 y，沿 x 延伸）。
    Horizontal,
}

/// Figma 磁吸辅助线（渲染层按方向着色：对齐线洋红、等间距线青色）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SnapGuide {
    /// 辅助线方向。
    pub axis: SnapGuideAxis,
    /// 辅助线所在世界坐标（`Vertical` 为 x，`Horizontal` 为 y）。
    pub position: f32,
    /// 线段起点（世界坐标，沿 `axis` 方向）。
    pub start: f32,
    /// 线段终点（世界坐标，沿 `axis` 方向）。
    pub end: f32,
}

/// 选中框：世界坐标 AABB 与当前选中条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectionBox {
    /// AABB 最小角 `[x, y]`（世界坐标）。
    pub min: [f32; 2],
    /// AABB 最大角 `[x, y]`（世界坐标）。
    pub max: [f32; 2],
    /// 当前选中的条目标识列表。
    pub item_ids: Vec<BoardItemId>,
}

/// 像素吸色放大镜的采样描述。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PixelPickerSample {
    /// 光标屏幕坐标（逻辑像素）。
    pub cursor_screen: [f32; 2],
    /// 光标对应的世界坐标。
    pub cursor_world: [f32; 2],
    /// 放大镜源像素矩形 `[x, y, width, height]`（源图像素坐标）。
    pub source_rect: [u32; 4],
}

fn default_true() -> bool {
    true
}

/// 每帧由 `refcanvas-ui` + 应用状态生成的只读渲染快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasFrameSnapshot {
    /// 当前相机变换。
    pub camera: CameraTransform,
    /// 当前相机阻尼模式。
    pub damping_mode: CameraDampingMode,
    /// 当前视口可见的条目（已按视口裁剪）。
    pub items: Vec<BoardItemRenderDesc>,
    /// Figma 磁吸辅助线。
    pub snap_guides: Vec<SnapGuide>,
    /// 选中框；无选中时为 `None`。
    pub selection: Option<SelectionBox>,
    /// 像素吸色放大镜采样；未启用吸色时为 `None`。
    pub pixel_picker: Option<PixelPickerSample>,
    /// 开启画布全局灰度查看（测明度 Value Check）。
    #[serde(default)]
    pub grayscale: bool,
    /// 是否显示画布背景世界点阵。
    #[serde(default = "default_true")]
    pub show_grid_dots: bool,
}

impl Default for CanvasFrameSnapshot {
    fn default() -> Self {
        Self {
            camera: CameraTransform::default(),
            damping_mode: CameraDampingMode::default(),
            items: Vec::new(),
            snap_guides: Vec::new(),
            selection: None,
            pixel_picker: None,
            grayscale: false,
            show_grid_dots: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// 全部取二进制可精确表示的浮点数，保证 JSON 往返逐位一致。
    fn sample_snapshot() -> CanvasFrameSnapshot {
        CanvasFrameSnapshot {
            camera: CameraTransform {
                pan: [16.0, -32.5],
                zoom: 0.75,
                viewport: [1920.0, 1080.0],
            },
            damping_mode: CameraDampingMode::InstantZeroDamping,
            items: vec![BoardItemRenderDesc {
                item_id: BoardItemId(7),
                asset_id: AssetId(1024),
                position: [-128.0, 64.5],
                rotation: 0.5,
                scale: [1.25, 1.25],
                crop_uv: [0.0, 0.0, 0.5, 1.0],
                opacity: 0.75,
                lut_enabled: true,
                split_x: Some(960.0),
            }],
            snap_guides: vec![
                SnapGuide {
                    axis: SnapGuideAxis::Vertical,
                    position: 64.0,
                    start: -32.0,
                    end: 256.0,
                },
                SnapGuide {
                    axis: SnapGuideAxis::Horizontal,
                    position: -16.0,
                    start: 0.0,
                    end: 512.0,
                },
            ],
            selection: Some(SelectionBox {
                min: [-256.0, -128.0],
                max: [256.0, 128.0],
                item_ids: vec![BoardItemId(7), BoardItemId(9)],
            }),
            pixel_picker: Some(PixelPickerSample {
                cursor_screen: [640.0, 360.0],
                cursor_world: [128.0, 64.0],
                source_rect: [100, 200, 11, 11],
            }),
            grayscale: true,
            show_grid_dots: false,
        }
    }

    #[test]
    fn typed_ids_serialize_transparently_and_roundtrip() {
        let asset = AssetId(42);
        let item = BoardItemId(7);

        let asset_json = serde_json::to_string(&asset).expect("serialize AssetId");
        let item_json = serde_json::to_string(&item).expect("serialize BoardItemId");
        assert_eq!(asset_json, "42");
        assert_eq!(item_json, "7");

        let asset_back: AssetId = serde_json::from_str(&asset_json).expect("deserialize AssetId");
        let item_back: BoardItemId =
            serde_json::from_str(&item_json).expect("deserialize BoardItemId");
        assert_eq!(asset_back, asset);
        assert_eq!(item_back, item);
    }

    #[test]
    fn request_id_is_copy_hashable_and_distinct_from_raw_u64() {
        let first = RequestId(1);
        let second = first;
        let mut set = HashSet::new();
        set.insert(first);
        set.insert(second);
        set.insert(RequestId(2));

        assert_eq!(set.len(), 2);
        assert_eq!(first.to_string(), "req#1");
        assert_eq!(AssetId(1).to_string(), "asset#1");
        assert_eq!(BoardItemId(1).to_string(), "item#1");
    }

    #[test]
    fn backend_command_keeps_payloads() {
        let command = BackendCommand::ComputeColorMatch {
            req_id: RequestId(3),
            source: AssetId(10),
            reference: AssetId(11),
            lut_size: 33,
        };
        assert_eq!(
            command,
            BackendCommand::ComputeColorMatch {
                req_id: RequestId(3),
                source: AssetId(10),
                reference: AssetId(11),
                lut_size: 33,
            }
        );

        let export = BackendCommand::ExportCubeLut {
            path: PathBuf::from("look.cube"),
            lut_size: 65,
            data: vec![[0.0, 0.5, 1.0]],
        };
        match &export {
            BackendCommand::ExportCubeLut { data, lut_size, .. } => {
                assert_eq!(*lut_size, 65);
                assert_eq!(data.len(), 1);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn backend_event_shares_pixel_buffer_without_copy() {
        let pixels: Arc<[u8]> = Arc::from(vec![1_u8, 2, 3, 4]);
        let event = BackendEvent::DecodedImageReady {
            req_id: RequestId(5),
            asset_id: AssetId(6),
            width: 2,
            height: 2,
            is_hdr: false,
            pixels: Arc::clone(&pixels),
            tile_rect: Some([0, 0, 512, 512]),
        };

        match event {
            BackendEvent::DecodedImageReady {
                pixels: received, ..
            } => {
                assert!(Arc::ptr_eq(&pixels, &received));
                assert_eq!(&*received, &[1_u8, 2, 3, 4]);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn backend_event_display_hdr_carries_multiplier() {
        let event = BackendEvent::DisplayHdrChanged {
            is_hdr: true,
            sdr_white_level_multiplier: 2.5,
            max_luminance_nits: 1000.0,
        };
        match event {
            BackendEvent::DisplayHdrChanged {
                is_hdr,
                sdr_white_level_multiplier,
                max_luminance_nits,
            } => {
                assert!(is_hdr);
                assert!((sdr_white_level_multiplier - 2.5).abs() < f32::EPSILON);
                assert!((max_luminance_nits - 1000.0).abs() < f32::EPSILON);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn canvas_frame_snapshot_roundtrips_through_json() {
        let snapshot = sample_snapshot();
        let json = serde_json::to_string(&snapshot).expect("serialize snapshot");
        let back: CanvasFrameSnapshot = serde_json::from_str(&json).expect("deserialize snapshot");
        assert_eq!(back, snapshot);
    }

    #[test]
    fn camera_transform_defaults_to_identity() {
        let camera = CameraTransform::default();
        assert_eq!(camera.pan, [0.0, 0.0]);
        assert!((camera.zoom - 1.0).abs() < f32::EPSILON);
        assert_eq!(camera.viewport, [0.0, 0.0]);
        assert_eq!(
            CameraDampingMode::default(),
            CameraDampingMode::SpringSmooth
        );
    }

    #[test]
    fn canvas_frame_snapshot_default_is_empty_board() {
        let snapshot = CanvasFrameSnapshot::default();
        assert!(snapshot.items.is_empty());
        assert!(snapshot.snap_guides.is_empty());
        assert!(snapshot.selection.is_none());
        assert!(snapshot.pixel_picker.is_none());
        assert!(!snapshot.grayscale);
        assert!(snapshot.show_grid_dots);
    }

    #[test]
    fn canvas_frame_snapshot_serde_defaults_new_view_flags() {
        let legacy_json = r#"{
            "camera": {"pan": [0.0, 0.0], "zoom": 1.0, "viewport": [1280.0, 720.0]},
            "damping_mode": "SpringSmooth",
            "items": [],
            "snap_guides": [],
            "selection": null,
            "pixel_picker": null
        }"#;
        let back: CanvasFrameSnapshot =
            serde_json::from_str(legacy_json).expect("deserialize legacy snapshot");
        assert!(!back.grayscale);
        assert!(back.show_grid_dots);
    }
}
