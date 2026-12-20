//! `refcanvas-core`：领域模型、跨线程消息契约、SQLite 索引、目录扫描、序列折叠与 Blake3 重连。
//!
//! 本 crate 禁止包含任何 GPU / `winit` / `egui` / `windows-rs` 代码
//! （见《RefCanvas Next 架构与模块化执行计划书》3.2 节单向依赖矩阵）。

pub mod contract;
pub mod db;
pub mod domain;
pub mod scanner;

pub use contract::{
    AssetId, BackendCommand, BackendEvent, BoardItemId, BoardItemRenderDesc, CameraDampingMode,
    CameraTransform, CanvasFrameSnapshot, PixelPickerSample, RequestId, SelectionBox, SnapGuide,
    SnapGuideAxis,
};
pub use db::{
    AssetRecord, BoardItemRecord, BoardRecord, CURRENT_USER_VERSION, Database, DbError, NewAsset,
};
pub use domain::{AssetKind, ColorSpaceTag};
pub use scanner::{CancelToken, ScanConfig, ScanSummary, scan_and_index};
