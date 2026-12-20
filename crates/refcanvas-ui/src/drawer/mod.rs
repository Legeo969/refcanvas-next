//! Eagle 风格可折叠资产抽屉（M2-T4）。
//!
//! - `Tab` 键平滑展开/收起左侧抽屉；
//! - 搜索框 + 格式/标签过滤；
//! - 虚拟滚动等高网格（只绘制可见行，支撑万级素材目录）；
//! - 序列卡片悬停搓帧（Scrubbing）；
//! - 卡片拖拽甩入无限画布（由应用层把屏幕坐标转成世界坐标生成 `BoardItem`）。

pub mod grid;
pub mod scrub;
pub mod state;

pub use grid::GridLayout;
pub use scrub::{scrub_frame_index, scrub_position};
pub use state::{
    ANIMATION_SECONDS, CARD_MIN_WIDTH, DRAWER_WIDTH, DrawerAction, DrawerAsset, DrawerCard,
    DrawerFilter, DrawerOutput, DrawerState, THUMBNAIL_EDGE, kind_label,
};
