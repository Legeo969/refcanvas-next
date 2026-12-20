//! 白板视图模型：资产登记、条目列表与渲染快照/场景转换（纯 CPU，不依赖 GPU）。

use std::collections::HashMap;
use std::path::PathBuf;

use refcanvas_core::{
    AssetId, BoardItemId, BoardItemRenderDesc, CameraDampingMode, CameraTransform,
    CanvasFrameSnapshot, PixelPickerSample, SelectionBox, SnapGuide,
};
use refcanvas_render::scene::SceneItem;
use refcanvas_ui::HitTarget;
use refcanvas_ui::interaction::SnapCandidate;

/// 已登记资产。
#[derive(Debug, Clone)]
pub struct AssetEntry {
    /// 磁盘路径（只存路径，绝不复制源文件）。
    pub path: PathBuf,
    /// 原始像素尺寸 `[宽, 高]`。
    pub natural: [u32; 2],
    /// 来源 URL（浏览器扩展捕获时附带；本地文件为 `None`）。
    pub source_url: Option<String>,
}

/// 白板条目状态。
#[derive(Debug, Clone)]
pub struct BoardItemState {
    /// 条目标识。
    pub id: BoardItemId,
    /// 引用资产。
    pub asset: AssetId,
    /// 世界坐标中心点。
    pub position: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放（`1.0` 表示 1 图像像素 = 1 世界单位）。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`。
    pub crop_uv: [f32; 4],
    /// 透明度。
    pub opacity: f32,
}

/// 本地新建资产（拖入窗口的散图）的 id 命名空间起点。
///
/// SQLite 索引库里的资产 id 从 1 开始递增，两者共用同一个
/// `SharedPathMap` 与纹理池键空间，因此必须错开，避免 id 撞车。
pub const LOCAL_ASSET_ID_BASE: u64 = 1 << 40;

/// 白板视图模型。
#[derive(Debug, Default)]
pub struct Board {
    next_asset: u64,
    next_item: u64,
    assets: HashMap<AssetId, AssetEntry>,
    items: Vec<BoardItemState>,
    selected: Option<BoardItemId>,
    undo_stack: Vec<Vec<BoardItemState>>,
    redo_stack: Vec<Vec<BoardItemState>>,
}

impl Board {
    /// 创建空白板。
    pub fn new() -> Self {
        Self {
            next_asset: LOCAL_ASSET_ID_BASE,
            next_item: 1,
            ..Default::default()
        }
    }

    /// 登记一个资产并返回其 ID。
    pub fn add_asset(&mut self, path: PathBuf, natural: [u32; 2]) -> AssetId {
        self.add_asset_with_source(path, natural, None)
    }

    /// 登记一个带来源 URL 元数据的资产（浏览器扩展捕获的网页图片）。
    pub fn add_asset_with_source(
        &mut self,
        path: PathBuf,
        natural: [u32; 2],
        source_url: Option<String>,
    ) -> AssetId {
        let id = AssetId(self.next_asset);
        self.next_asset += 1;
        self.assets.insert(
            id,
            AssetEntry {
                path,
                natural,
                source_url,
            },
        );
        id
    }

    /// 按外部给定标识登记资产（资产抽屉里的库资产，id 由 SQLite 分配）。
    ///
    /// 已登记时只更新尺寸，保持引用稳定。
    pub fn register_asset(&mut self, id: AssetId, path: PathBuf, natural: [u32; 2]) -> AssetId {
        self.assets.insert(
            id,
            AssetEntry {
                path,
                natural,
                source_url: None,
            },
        );
        id
    }

    /// 查询资产的来源 URL 元数据。
    pub fn source_url(&self, id: AssetId) -> Option<&str> {
        self.assets.get(&id)?.source_url.as_deref()
    }

    /// 查询资产。
    pub fn asset(&self, id: AssetId) -> Option<&AssetEntry> {
        self.assets.get(&id)
    }

    /// 在指定世界坐标放置一个 1:1 缩放的条目。
    pub fn add_item(&mut self, asset: AssetId, center: [f32; 2]) -> BoardItemId {
        self.next_item += 1;
        let id = BoardItemId(self.next_item);
        self.items.push(BoardItemState {
            id,
            asset,
            position: center,
            rotation: 0.0,
            scale: [1.0, 1.0],
            crop_uv: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
        });
        id
    }

    /// 返回画布全部条目的只读切片（供仿色选择器与工程持久化使用）。
    pub fn items(&self) -> &[BoardItemState] {
        &self.items
    }

    /// 记录当前条目快照入撤销栈（最多保留 64 步）。
    pub fn push_undo(&mut self) {
        self.undo_stack.push(self.items.clone());
        if self.undo_stack.len() > 64 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    /// 撤销上一步画布变更（`Ctrl+Z`）。
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.items.clone());
        self.items = prev;
        if let Some(sel) = self.selected
            && !self.items.iter().any(|i| i.id == sel)
        {
            self.selected = None;
        }
        true
    }

    /// 重做（`Ctrl+Y`）。
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.items.clone());
        self.items = next;
        true
    }

    /// 顺时针旋转当前选中条目 90°（`R`）。
    pub fn rotate_selected_cw(&mut self) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        self.push_undo();
        if let Some(item) = self.item_mut(id) {
            item.rotation = (item.rotation + std::f32::consts::FRAC_PI_2) % std::f32::consts::TAU;
            true
        } else {
            false
        }
    }

    /// 将当前选中条目移至最顶层（`]`）。
    pub fn bring_selected_to_front(&mut self) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        if pos + 1 == self.items.len() {
            return false;
        }
        self.push_undo();
        let item = self.items.remove(pos);
        self.items.push(item);
        true
    }

    /// 将当前选中条目移至最底层（`[`）。
    pub fn send_selected_to_back(&mut self) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        if pos == 0 {
            return false;
        }
        self.push_undo();
        let item = self.items.remove(pos);
        self.items.insert(0, item);
        true
    }

    /// 直接插入完整状态的条目（供工程持久化恢复使用）。
    pub fn restore_item(
        &mut self,
        asset: AssetId,
        position: [f32; 2],
        rotation: f32,
        scale: [f32; 2],
        crop_uv: [f32; 4],
        opacity: f32,
    ) -> BoardItemId {
        self.next_item += 1;
        let id = BoardItemId(self.next_item);
        self.items.push(BoardItemState {
            id,
            asset,
            position,
            rotation,
            scale: [scale[0].clamp(0.05, 20.0), scale[1].clamp(0.05, 20.0)],
            crop_uv,
            opacity: opacity.clamp(0.0, 1.0),
        });
        id
    }

    /// 条目数量。
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// 当前选中条目。
    pub fn selected(&self) -> Option<BoardItemId> {
        self.selected
    }

    /// 按标识查找条目。
    pub fn item(&self, id: BoardItemId) -> Option<&BoardItemState> {
        self.items.iter().find(|item| item.id == id)
    }

    /// 按标识可变查找条目。
    pub fn item_mut(&mut self, id: BoardItemId) -> Option<&mut BoardItemState> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    /// 设置条目缩放（限制在合法范围 `[0.05, 20.0]`）。
    pub fn set_scale(&mut self, id: BoardItemId, scale: [f32; 2]) -> bool {
        match self.item_mut(id) {
            Some(item) => {
                item.scale = [scale[0].clamp(0.05, 20.0), scale[1].clamp(0.05, 20.0)];
                true
            }
            None => false,
        }
    }

    /// 将画布全部参考图按统一视觉高度水平整齐排列（复刻图 3 参考板画廊排布）。
    pub fn align_items_horizontally(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let gap = 28.0_f32;
        let sizes: Vec<[f32; 2]> = self
            .items
            .iter()
            .map(|item| self.item_world_size(item))
            .collect();
        let total_w: f32 =
            sizes.iter().map(|s| s[0]).sum::<f32>() + gap * (sizes.len().saturating_sub(1) as f32);
        let mut cursor_x = -total_w * 0.5;
        for (item, size) in self.items.iter_mut().zip(sizes.iter()) {
            item.position = [cursor_x + size[0] * 0.5, 0.0];
            cursor_x += size[0] + gap;
        }
    }

    /// 设置条目中心（世界坐标）。
    pub fn set_position(&mut self, id: BoardItemId, position: [f32; 2]) -> bool {
        match self.item_mut(id) {
            Some(item) => {
                item.position = position;
                true
            }
            None => false,
        }
    }

    /// 设置条目裁切 UV（自动夹紧到合法范围）。
    pub fn set_crop_uv(&mut self, id: BoardItemId, crop_uv: [f32; 4]) -> bool {
        match self.item_mut(id) {
            Some(item) => {
                item.crop_uv = refcanvas_ui::interaction::clamp_crop_uv(crop_uv);
                true
            }
            None => false,
        }
    }

    /// 复制一个条目并偏移放置（返回新条目标识）。
    pub fn duplicate_item(&mut self, id: BoardItemId, offset: [f32; 2]) -> Option<BoardItemId> {
        let source = self.item(id)?.clone();
        self.next_item += 1;
        let new_id = BoardItemId(self.next_item);
        self.items.push(BoardItemState {
            id: new_id,
            position: [
                source.position[0] + offset[0],
                source.position[1] + offset[1],
            ],
            ..source
        });
        Some(new_id)
    }

    /// 删除条目（返回被删除的条目）。
    pub fn remove_item(&mut self, id: BoardItemId) -> Option<BoardItemState> {
        let index = self.items.iter().position(|item| item.id == id)?;
        let removed = self.items.remove(index);
        if self.selected == Some(id) {
            self.selected = None;
        }
        Some(removed)
    }

    /// 生成参与磁吸的邻近条目（排除正在拖动的条目）。
    pub fn snap_candidates(&self, exclude: Option<BoardItemId>) -> Vec<SnapCandidate> {
        self.items
            .iter()
            .filter(|item| Some(item.id) != exclude)
            .filter(|item| self.assets.contains_key(&item.asset))
            .map(|item| {
                let (min, max) = self.item_bounds(item);
                SnapCandidate {
                    id: item.id,
                    rect: refcanvas_ui::interaction::SnapRect { min, max },
                }
            })
            .collect()
    }

    /// 设置选中条目。
    pub fn select(&mut self, id: Option<BoardItemId>) {
        self.selected = id;
    }

    /// 条目世界尺寸 `[宽, 高]`。
    pub fn item_world_size(&self, item: &BoardItemState) -> [f32; 2] {
        let natural = self
            .assets
            .get(&item.asset)
            .map(|entry| entry.natural)
            .unwrap_or([1, 1]);
        [
            natural[0] as f32 * item.scale[0].abs(),
            natural[1] as f32 * item.scale[1].abs(),
        ]
    }

    /// 条目的世界 AABB（含旋转）。
    pub fn item_bounds(&self, item: &BoardItemState) -> ([f32; 2], [f32; 2]) {
        let size = self.item_world_size(item);
        let (sin, cos) = item.rotation.sin_cos();
        let hw = (size[0] * 0.5 * cos).abs() + (size[1] * 0.5 * sin).abs();
        let hh = (size[0] * 0.5 * sin).abs() + (size[1] * 0.5 * cos).abs();
        (
            [item.position[0] - hw, item.position[1] - hh],
            [item.position[0] + hw, item.position[1] + hh],
        )
    }

    /// `Space` 聚焦目标：选中条目，否则全部条目的并集；无条目时为 `None`。
    pub fn focus_rect(&self) -> Option<([f32; 2], [f32; 2])> {
        if let Some(selected) = self.selected {
            if let Some(item) = self.items.iter().find(|item| item.id == selected) {
                return Some(self.item_bounds(item));
            }
        }
        let mut iter = self.items.iter();
        let first = iter.next()?;
        let (mut min, mut max) = self.item_bounds(first);
        for item in iter {
            let (imin, imax) = self.item_bounds(item);
            min[0] = min[0].min(imin[0]);
            min[1] = min[1].min(imin[1]);
            max[0] = max[0].max(imax[0]);
            max[1] = max[1].max(imax[1]);
        }
        Some((min, max))
    }

    /// 点击拾取目标列表（按绘制顺序）。
    pub fn hit_targets(&self) -> Vec<HitTarget> {
        self.items
            .iter()
            .map(|item| HitTarget {
                id: item.id,
                center: item.position,
                size: self.item_world_size(item),
                rotation: item.rotation,
            })
            .collect()
    }

    /// 转换为渲染场景条目。
    pub fn scene_items(&self) -> Vec<SceneItem> {
        self.items
            .iter()
            .filter_map(|item| {
                let entry = self.assets.get(&item.asset)?;
                Some(SceneItem {
                    item_id: item.id,
                    asset: item.asset,
                    position: item.position,
                    rotation: item.rotation,
                    scale: item.scale,
                    crop_uv: item.crop_uv,
                    opacity: item.opacity,
                    natural_size: entry.natural,
                })
            })
            .collect()
    }

    /// 生成冻结契约中的只读渲染快照（含磁吸辅助线与像素吸色采样）。
    pub fn snapshot(
        &self,
        camera: CameraTransform,
        damping: CameraDampingMode,
        snap_guides: Vec<SnapGuide>,
        pixel_picker: Option<PixelPickerSample>,
    ) -> CanvasFrameSnapshot {
        let items: Vec<BoardItemRenderDesc> = self
            .items
            .iter()
            .filter(|item| self.assets.contains_key(&item.asset))
            .map(|item| BoardItemRenderDesc {
                item_id: item.id,
                asset_id: item.asset,
                position: item.position,
                rotation: item.rotation,
                scale: item.scale,
                crop_uv: item.crop_uv,
                opacity: item.opacity,
                lut_enabled: false,
                split_x: None,
            })
            .collect();
        let selection = self.selected.and_then(|id| {
            self.items.iter().find(|item| item.id == id).map(|item| {
                let (min, max) = self.item_bounds(item);
                SelectionBox {
                    min,
                    max,
                    item_ids: vec![id],
                }
            })
        });
        CanvasFrameSnapshot {
            camera,
            damping_mode: damping,
            items,
            snap_guides,
            selection,
            pixel_picker,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> CameraTransform {
        CameraTransform {
            pan: [0.0, 0.0],
            zoom: 1.0,
            viewport: [1280.0, 720.0],
        }
    }

    #[test]
    fn dropping_two_assets_creates_two_items() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [400, 300]);
        let b = board.add_asset(PathBuf::from("b.png"), [800, 600]);
        assert_ne!(a, b);
        let first = board.add_item(a, [0.0, 0.0]);
        let second = board.add_item(b, [500.0, 0.0]);
        assert_ne!(first, second);
        assert_eq!(board.item_count(), 2);
        assert_eq!(board.scene_items().len(), 2);
    }

    #[test]
    fn scale_maps_image_pixels_to_world_units() {
        let mut board = Board::new();
        let asset = board.add_asset(PathBuf::from("a.png"), [400, 300]);
        let id = board.add_item(asset, [100.0, 50.0]);
        let item = board.items.iter().find(|item| item.id == id).expect("item");
        assert_eq!(board.item_world_size(item), [400.0, 300.0]);
        let (min, max) = board.item_bounds(item);
        assert_eq!(min, [-100.0, -100.0]);
        assert_eq!(max, [300.0, 200.0]);
    }

    #[test]
    fn focus_rect_prefers_selected_item_then_all_items() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let b = board.add_asset(PathBuf::from("b.png"), [100, 100]);
        let first = board.add_item(a, [0.0, 0.0]);
        board.add_item(b, [500.0, 0.0]);

        let (min, max) = board.focus_rect().expect("all items bounds");
        assert_eq!(min, [-50.0, -50.0]);
        assert_eq!(max, [550.0, 50.0]);

        board.select(Some(first));
        let (min, max) = board.focus_rect().expect("selected bounds");
        assert_eq!(min, [-50.0, -50.0]);
        assert_eq!(max, [50.0, 50.0]);
    }

    #[test]
    fn empty_board_has_no_focus_rect() {
        let board = Board::new();
        assert!(board.focus_rect().is_none());
        assert!(board.scene_items().is_empty());
    }

    #[test]
    fn hit_targets_match_scene_items() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [200, 100]);
        let id = board.add_item(a, [10.0, 20.0]);
        let targets = board.hit_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, id);
        assert_eq!(targets[0].size, [200.0, 100.0]);
        assert_eq!(targets[0].center, [10.0, 20.0]);
    }

    #[test]
    fn duplicate_and_remove_keep_selection_and_items_consistent() {
        let mut board = Board::new();
        let asset = board.add_asset(PathBuf::from("a.png"), [200, 100]);
        let first = board.add_item(asset, [0.0, 0.0]);
        let copy = board
            .duplicate_item(first, [24.0, 24.0])
            .expect("duplicate");
        assert_ne!(copy, first);
        assert_eq!(board.item_count(), 2);
        let copied = board.item(copy).expect("copied item");
        assert_eq!(copied.position, [24.0, 24.0]);
        assert_eq!(copied.crop_uv, [0.0, 0.0, 1.0, 1.0]);

        board.select(Some(copy));
        assert_eq!(board.selected(), Some(copy));
        let removed = board.remove_item(copy).expect("removed");
        assert_eq!(removed.id, copy);
        assert_eq!(board.selected(), None, "删除选中项后清空选中");
        assert_eq!(board.item_count(), 1);
        assert!(board.remove_item(copy).is_none());
        assert!(board.duplicate_item(copy, [0.0, 0.0]).is_none());
    }

    #[test]
    fn position_and_crop_setters_clamp_values() {
        let mut board = Board::new();
        let asset = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let id = board.add_item(asset, [0.0, 0.0]);
        assert!(board.set_position(id, [12.5, -7.5]));
        assert_eq!(board.item(id).expect("item").position, [12.5, -7.5]);
        // 非法 UV（倒序 / 越界 / 零跨度）会被夹紧成合法裁切。
        assert!(board.set_crop_uv(id, [1.5, -0.2, 0.4, 0.9]));
        let uv = board.item(id).expect("item").crop_uv;
        assert!(uv.iter().all(|value| (0.0..=1.0).contains(value)));
        assert!(uv[2] - uv[0] >= refcanvas_ui::interaction::MIN_CROP_SPAN - 1.0e-6);
        assert!(uv[3] - uv[1] >= refcanvas_ui::interaction::MIN_CROP_SPAN - 1.0e-6);
        assert!(!board.set_position(BoardItemId(999), [0.0, 0.0]));
        assert!(!board.set_crop_uv(BoardItemId(999), [0.0, 0.0, 1.0, 1.0]));
    }

    #[test]
    fn snap_candidates_exclude_the_dragged_item() {
        let mut board = Board::new();
        let asset = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let first = board.add_item(asset, [0.0, 0.0]);
        let second = board.add_item(asset, [300.0, 0.0]);
        let all = board.snap_candidates(None);
        assert_eq!(all.len(), 2);
        let others = board.snap_candidates(Some(first));
        assert_eq!(others.len(), 1);
        assert_eq!(others[0].id, second);
        assert_eq!(others[0].rect.min, [250.0, -50.0]);
        assert_eq!(others[0].rect.max, [350.0, 50.0]);
    }

    #[test]
    fn snapshot_carries_items_and_selection_box() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [200, 100]);
        let id = board.add_item(a, [0.0, 0.0]);
        board.select(Some(id));
        let snapshot = board.snapshot(camera(), CameraDampingMode::SpringSmooth, Vec::new(), None);
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(snapshot.items[0].item_id, id);
        assert_eq!(snapshot.items[0].asset_id, a);
        assert!(!snapshot.items[0].lut_enabled);
        let selection = snapshot.selection.expect("selection box");
        assert_eq!(selection.item_ids, vec![id]);
        assert_eq!(selection.min, [-100.0, -50.0]);
        assert_eq!(selection.max, [100.0, 50.0]);
    }

    #[test]
    fn captured_asset_keeps_source_url_metadata() {
        let mut board = Board::new();
        let local = board.add_asset(PathBuf::from("a.png"), [200, 100]);
        assert_eq!(board.source_url(local), None, "本地文件没有来源 URL");

        let captured = board.add_asset_with_source(
            PathBuf::from("capture.png"),
            [640, 480],
            Some("https://example.com/art".to_string()),
        );
        assert_eq!(
            board.source_url(captured),
            Some("https://example.com/art"),
            "浏览器捕获资产必须保留来源 URL 元数据"
        );
        let entry = board.asset(captured).expect("asset entry");
        assert_eq!(entry.natural, [640, 480]);
        assert_eq!(board.source_url(AssetId(9999)), None);
    }
}
