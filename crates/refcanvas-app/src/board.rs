//! 白板视图模型：资产登记、条目列表与渲染快照/场景转换（纯 CPU，不依赖 GPU）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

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
    /// 透明度（`0.1..=1.0`）。
    pub opacity: f32,
    /// 是否锁定（锁定后禁止拖拽、缩放、旋转、删除与排版移动）。
    pub locked: bool,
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
    extra_selected: Vec<BoardItemId>,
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
            locked: false,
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
        self.prune_selection();
        true
    }

    /// 重做（`Ctrl+Y`）。
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.items.clone());
        self.items = next;
        self.prune_selection();
        true
    }

    /// 顺时针旋转当前选中条目 90°（`R`；锁定项跳过）。
    pub fn rotate_selected_cw(&mut self) -> bool {
        let ids: Vec<BoardItemId> = self
            .selected_ids()
            .into_iter()
            .filter(|id| self.item(*id).is_some_and(|item| !item.locked))
            .collect();
        if ids.is_empty() {
            return false;
        }
        self.push_undo();
        for id in ids {
            if let Some(item) = self.item_mut(id) {
                item.rotation =
                    (item.rotation + std::f32::consts::FRAC_PI_2) % std::f32::consts::TAU;
            }
        }
        true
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
    #[allow(clippy::too_many_arguments)]
    pub fn restore_item(
        &mut self,
        asset: AssetId,
        position: [f32; 2],
        rotation: f32,
        scale: [f32; 2],
        crop_uv: [f32; 4],
        opacity: f32,
        locked: bool,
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
            opacity: opacity.clamp(0.1, 1.0),
            locked,
        });
        id
    }

    /// 条目数量。
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// 当前主选中条目。
    pub fn selected(&self) -> Option<BoardItemId> {
        self.selected
    }

    /// 全部选中条目标识（主选中在前，其后为附加多选项）。
    pub fn selected_ids(&self) -> Vec<BoardItemId> {
        let mut out =
            Vec::with_capacity(usize::from(self.selected.is_some()) + self.extra_selected.len());
        if let Some(id) = self.selected {
            out.push(id);
        }
        out.extend(self.extra_selected.iter().copied());
        out
    }

    /// 当前选中条目总数。
    pub fn selected_count(&self) -> usize {
        usize::from(self.selected.is_some()) + self.extra_selected.len()
    }

    /// 切换指定条目的选中态（用于 `Shift+Click` 多选）。
    pub fn toggle_select(&mut self, id: BoardItemId) {
        if !self.items.iter().any(|item| item.id == id) {
            return;
        }
        if self.selected == Some(id) {
            if self.extra_selected.is_empty() {
                self.selected = None;
            } else {
                self.selected = Some(self.extra_selected.remove(0));
            }
        } else if let Some(pos) = self.extra_selected.iter().position(|x| *x == id) {
            self.extra_selected.remove(pos);
        } else if self.selected.is_none() {
            self.selected = Some(id);
        } else {
            self.extra_selected.push(id);
        }
    }

    /// 框选与世界矩形 `[min, max]` 相交的全部条目（返回选中数量）。
    pub fn select_in_world_rect(&mut self, min: [f32; 2], max: [f32; 2]) -> usize {
        let rmin = [min[0].min(max[0]), min[1].min(max[1])];
        let rmax = [min[0].max(max[0]), min[1].max(max[1])];
        let hits: Vec<BoardItemId> = self
            .items
            .iter()
            .filter(|item| {
                let (imin, imax) = self.item_bounds(item);
                imin[0] <= rmax[0] && imax[0] >= rmin[0] && imin[1] <= rmax[1] && imax[1] >= rmin[1]
            })
            .map(|item| item.id)
            .collect();
        self.extra_selected.clear();
        let mut iter = hits.into_iter();
        self.selected = iter.next();
        self.extra_selected.extend(iter);
        self.selected_count()
    }

    /// 清空全部选中态。
    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.extra_selected.clear();
    }

    fn prune_selection(&mut self) {
        if let Some(sel) = self.selected
            && !self.items.iter().any(|i| i.id == sel)
        {
            self.selected = None;
        }
        self.extra_selected
            .retain(|id| self.items.iter().any(|i| i.id == *id) && Some(*id) != self.selected);
        if self.selected.is_none() && !self.extra_selected.is_empty() {
            self.selected = Some(self.extra_selected.remove(0));
        }
    }

    /// 当前主选中项是否处于锁定状态。
    pub fn is_selected_locked(&self) -> bool {
        self.selected
            .and_then(|id| self.item(id))
            .is_some_and(|item| item.locked)
    }

    /// 切换全部选中项的锁定状态（以主选中项状态取反为准）。
    pub fn toggle_selected_lock(&mut self) -> bool {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return false;
        }
        let target_locked = !self.is_selected_locked();
        self.push_undo();
        for id in ids {
            if let Some(item) = self.item_mut(id) {
                item.locked = target_locked;
            }
        }
        true
    }

    /// 当前主选中项的不透明度（无选中时返回 `1.0`）。
    pub fn selected_opacity(&self) -> f32 {
        self.selected
            .and_then(|id| self.item(id))
            .map(|item| item.opacity)
            .unwrap_or(1.0)
    }

    /// 批量设置全部选中项的不透明度（夹紧至 `0.1..=1.0`）。
    pub fn set_selected_opacity(&mut self, opacity: f32) -> bool {
        let clamped = opacity.clamp(0.1, 1.0);
        let ids = self.selected_ids();
        if ids.is_empty() {
            return false;
        }
        let mut changed = false;
        for id in ids {
            if let Some(item) = self.item_mut(id)
                && (item.opacity - clamped).abs() > 1.0e-4
            {
                item.opacity = clamped;
                changed = true;
            }
        }
        changed
    }

    /// 平移全部未锁定的选中项（多选联动移动）。
    pub fn move_selected_by(&mut self, delta: [f32; 2]) {
        if delta == [0.0, 0.0] {
            return;
        }
        let ids = self.selected_ids();
        for id in ids {
            if let Some(item) = self.item_mut(id)
                && !item.locked
            {
                item.position[0] += delta[0];
                item.position[1] += delta[1];
            }
        }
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

    /// 将画布全部未锁定参考图按统一水平排布（复刻图 3 参考板画廊排布）。
    pub fn align_items_horizontally(&mut self) {
        let indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.locked)
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() {
            return;
        }
        let gap = 28.0_f32;
        let sizes: Vec<[f32; 2]> = indices
            .iter()
            .map(|&i| self.item_world_size(&self.items[i]))
            .collect();
        let total_w: f32 =
            sizes.iter().map(|s| s[0]).sum::<f32>() + gap * (sizes.len().saturating_sub(1) as f32);
        let mut cursor_x = -total_w * 0.5;
        for (&idx, size) in indices.iter().zip(sizes.iter()) {
            self.items[idx].position = [cursor_x + size[0] * 0.5, 0.0];
            cursor_x += size[0] + gap;
        }
    }

    /// 将画布上全部未锁定项按 `ceil(sqrt(n))` 列、固定间距 `28.0` 整齐网格排列（支持撤销）。
    pub fn align_grid(&mut self) -> bool {
        let indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.locked)
            .map(|(i, _)| i)
            .collect();
        let count = indices.len();
        if count == 0 {
            return false;
        }
        let gap = 28.0_f32;
        let cols = (count as f64).sqrt().ceil() as usize;
        let rows = count.div_ceil(cols);
        let mut col_w = vec![0.0_f32; cols];
        let mut row_h = vec![0.0_f32; rows];
        for (slot, &idx) in indices.iter().enumerate() {
            let (min, max) = self.item_bounds(&self.items[idx]);
            let w = max[0] - min[0];
            let h = max[1] - min[1];
            let r = slot / cols;
            let c = slot % cols;
            col_w[c] = col_w[c].max(w);
            row_h[r] = row_h[r].max(h);
        }
        let total_w: f32 = col_w.iter().sum::<f32>() + gap * (cols.saturating_sub(1) as f32);
        let total_h: f32 = row_h.iter().sum::<f32>() + gap * (rows.saturating_sub(1) as f32);
        let mut col_x = vec![0.0_f32; cols];
        let mut cx = -total_w * 0.5;
        for c in 0..cols {
            col_x[c] = cx + col_w[c] * 0.5;
            cx += col_w[c] + gap;
        }
        let mut row_y = vec![0.0_f32; rows];
        let mut cy = -total_h * 0.5;
        for r in 0..rows {
            row_y[r] = cy + row_h[r] * 0.5;
            cy += row_h[r] + gap;
        }
        self.push_undo();
        for (slot, &idx) in indices.iter().enumerate() {
            let r = slot / cols;
            let c = slot % cols;
            self.items[idx].position = [col_x[c], row_y[r]];
        }
        true
    }

    /// 选中 `>= 2` 项时，将全部未锁定选中项的左边缘对齐到最左侧项（支持撤销）。
    pub fn align_selected_left(&mut self) -> bool {
        let ids = self.selected_ids();
        if ids.len() < 2 {
            return false;
        }
        let mut min_left = f32::INFINITY;
        for &id in &ids {
            if let Some(item) = self.item(id) {
                let (min, _) = self.item_bounds(item);
                min_left = min_left.min(min[0]);
            }
        }
        if !min_left.is_finite() {
            return false;
        }
        let mut any_unlocked = false;
        for &id in &ids {
            if self.item(id).is_some_and(|i| !i.locked) {
                any_unlocked = true;
                break;
            }
        }
        if !any_unlocked {
            return false;
        }
        self.push_undo();
        for id in ids {
            let shift = self.item(id).and_then(|item| {
                if item.locked {
                    return None;
                }
                let (min, _) = self.item_bounds(item);
                Some(min_left - min[0])
            });
            if let (Some(dx), Some(item)) = (shift, self.item_mut(id)) {
                item.position[0] += dx;
            }
        }
        true
    }

    /// 选中 `>= 2` 项时，将全部未锁定选中项的顶边缘对齐到最顶部项（支持撤销）。
    pub fn align_selected_top(&mut self) -> bool {
        let ids = self.selected_ids();
        if ids.len() < 2 {
            return false;
        }
        let mut min_top = f32::INFINITY;
        for &id in &ids {
            if let Some(item) = self.item(id) {
                let (min, _) = self.item_bounds(item);
                min_top = min_top.min(min[1]);
            }
        }
        if !min_top.is_finite() {
            return false;
        }
        let mut any_unlocked = false;
        for &id in &ids {
            if self.item(id).is_some_and(|i| !i.locked) {
                any_unlocked = true;
                break;
            }
        }
        if !any_unlocked {
            return false;
        }
        self.push_undo();
        for id in ids {
            let shift = self.item(id).and_then(|item| {
                if item.locked {
                    return None;
                }
                let (min, _) = self.item_bounds(item);
                Some(min_top - min[1])
            });
            if let (Some(dy), Some(item)) = (shift, self.item_mut(id)) {
                item.position[1] += dy;
            }
        }
        true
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
        self.prune_selection();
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

    /// 单选条目（清空附加多选）。
    pub fn select(&mut self, id: Option<BoardItemId>) {
        self.selected = id;
        self.extra_selected.clear();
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

    /// 生成冻结契约中的只读渲染快照（默认非灰度、显示点阵）。
    #[cfg(test)]
    pub fn snapshot(
        &self,
        camera: CameraTransform,
        damping: CameraDampingMode,
        snap_guides: Vec<SnapGuide>,
        pixel_picker: Option<PixelPickerSample>,
    ) -> CanvasFrameSnapshot {
        self.snapshot_with_view_flags(camera, damping, snap_guides, pixel_picker, false, true)
    }

    /// 生成包含灰度测明度与背景点阵开关的只读渲染快照。
    pub fn snapshot_with_view_flags(
        &self,
        camera: CameraTransform,
        damping: CameraDampingMode,
        snap_guides: Vec<SnapGuide>,
        pixel_picker: Option<PixelPickerSample>,
        grayscale: bool,
        show_grid_dots: bool,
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
        let selected_ids = self.selected_ids();
        let selection = if selected_ids.is_empty() {
            None
        } else {
            let mut min = [f32::INFINITY, f32::INFINITY];
            let mut max = [f32::NEG_INFINITY, f32::NEG_INFINITY];
            let mut valid_ids = Vec::with_capacity(selected_ids.len());
            for id in selected_ids {
                if let Some(item) = self.items.iter().find(|it| it.id == id) {
                    let (imin, imax) = self.item_bounds(item);
                    min[0] = min[0].min(imin[0]);
                    min[1] = min[1].min(imin[1]);
                    max[0] = max[0].max(imax[0]);
                    max[1] = max[1].max(imax[1]);
                    valid_ids.push(id);
                }
            }
            if valid_ids.is_empty() {
                None
            } else {
                Some(SelectionBox {
                    min,
                    max,
                    item_ids: valid_ids,
                })
            }
        };
        CanvasFrameSnapshot {
            camera,
            damping_mode: damping,
            items,
            snap_guides,
            selection,
            pixel_picker,
            grayscale,
            show_grid_dots,
        }
    }

    /// 将整个参考板合成为一张深炭黑底（`#0E0F12`）高清 PNG（最长边上限 `3840px`）。
    pub fn export_composite_png(&self, out_path: &Path) -> Result<(u32, u32), String> {
        let mut iter = self
            .items
            .iter()
            .filter(|item| self.assets.contains_key(&item.asset));
        let Some(first) = iter.next() else {
            return Err("当前参考板为空，无法导出 PNG".to_string());
        };
        let (mut min, mut max) = self.item_bounds(first);
        for item in iter {
            let (imin, imax) = self.item_bounds(item);
            min[0] = min[0].min(imin[0]);
            min[1] = min[1].min(imin[1]);
            max[0] = max[0].max(imax[0]);
            max[1] = max[1].max(imax[1]);
        }
        let pad = 40.0_f32;
        min[0] -= pad;
        min[1] -= pad;
        max[0] += pad;
        max[1] += pad;

        let world_w = (max[0] - min[0]).max(1.0);
        let world_h = (max[1] - min[1]).max(1.0);
        let max_edge = 3840.0_f32;
        let px_per_world = (max_edge / world_w.max(world_h)).min(1.0);
        let out_w = (world_w * px_per_world).round().clamp(1.0, max_edge) as u32;
        let out_h = (world_h * px_per_world).round().clamp(1.0, max_edge) as u32;

        let mut canvas = vec![0_u8; out_w as usize * out_h as usize * 4];
        for px in canvas.chunks_exact_mut(4) {
            px[0] = 0x0E;
            px[1] = 0x0F;
            px[2] = 0x12;
            px[3] = 0xFF;
        }

        for item in &self.items {
            let Some(asset) = self.assets.get(&item.asset) else {
                continue;
            };
            let decoded = if refcanvas_media::is_hdr_extension(&asset.path) {
                refcanvas_media::decode_hdr_file(&asset.path)
                    .map(|hdr| hdr.to_rgba8_tonemapped(0.0))
                    .map_err(|e| format!("解码 HDR 失败 {}: {e}", asset.path.display()))?
            } else {
                refcanvas_media::decode_file(&asset.path)
                    .map_err(|e| format!("解码图像失败 {}: {e}", asset.path.display()))?
            };
            if decoded.width == 0 || decoded.height == 0 {
                continue;
            }
            let (bmin, bmax) = self.item_bounds(item);
            let dst_x0 = (((bmin[0] - min[0]) * px_per_world).floor() as i32).max(0);
            let dst_y0 = (((bmin[1] - min[1]) * px_per_world).floor() as i32).max(0);
            let dst_x1 = (((bmax[0] - min[0]) * px_per_world).ceil() as i32).min(out_w as i32);
            let dst_y1 = (((bmax[1] - min[1]) * px_per_world).ceil() as i32).min(out_h as i32);

            let size = self.item_world_size(item);
            if size[0].abs() < 1.0e-3 || size[1].abs() < 1.0e-3 {
                continue;
            }
            let (sin_r, cos_r) = (-item.rotation).sin_cos();
            let [u0, v0, u1, v1] = item.crop_uv;
            let du = u1 - u0;
            let dv = v1 - v0;
            let opacity = item.opacity.clamp(0.0, 1.0);
            let sw = decoded.width as f32;
            let sh = decoded.height as f32;

            for dy in dst_y0..dst_y1 {
                let wy = min[1] + (dy as f32 + 0.5) / px_per_world;
                let rel_y = wy - item.position[1];
                let row_off = dy as usize * out_w as usize * 4;
                for dx in dst_x0..dst_x1 {
                    let wx = min[0] + (dx as f32 + 0.5) / px_per_world;
                    let rel_x = wx - item.position[0];
                    // Inverse rotate back into item local space
                    let lx = rel_x * cos_r - rel_y * sin_r;
                    let ly = rel_x * sin_r + rel_y * cos_r;
                    let nu = lx / size[0] + 0.5;
                    let nv = ly / size[1] + 0.5;
                    if !(0.0..=1.0).contains(&nu) || !(0.0..=1.0).contains(&nv) {
                        continue;
                    }
                    let u = u0 + nu * du;
                    let v = v0 + nv * dv;
                    let sx = (u * sw - 0.5).clamp(0.0, (sw - 1.0).max(0.0));
                    let sy = (v * sh - 0.5).clamp(0.0, (sh - 1.0).max(0.0));
                    let sample = sample_bilinear_rgba8(
                        &decoded.pixels,
                        decoded.width,
                        decoded.height,
                        sx,
                        sy,
                    );
                    let src_a = (sample[3] / 255.0) * opacity;
                    if src_a <= 1.0e-4 {
                        continue;
                    }
                    let inv_a = 1.0 - src_a;
                    let idx = row_off + dx as usize * 4;
                    canvas[idx] = (sample[0] * src_a + canvas[idx] as f32 * inv_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    canvas[idx + 1] = (sample[1] * src_a + canvas[idx + 1] as f32 * inv_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    canvas[idx + 2] = (sample[2] * src_a + canvas[idx + 2] as f32 * inv_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    canvas[idx + 3] = 255;
                }
            }
        }

        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?;
        }
        let img = refcanvas_media::DecodedImage {
            width: out_w,
            height: out_h,
            pixels: canvas,
        };
        let bytes = refcanvas_media::encode_png(&img).map_err(|e| format!("编码 PNG 失败：{e}"))?;
        std::fs::write(out_path, bytes).map_err(|e| format!("写入 PNG 失败：{e}"))?;
        Ok((out_w, out_h))
    }
}

fn sample_bilinear_rgba8(pixels: &[u8], width: u32, height: u32, x: f32, y: f32) -> [f32; 4] {
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let fetch = |px: u32, py: u32| -> [f32; 4] {
        let i = ((py * width + px) * 4) as usize;
        [
            pixels[i] as f32,
            pixels[i + 1] as f32,
            pixels[i + 2] as f32,
            pixels[i + 3] as f32,
        ]
    };
    let c00 = fetch(x0, y0);
    let c10 = fetch(x1, y0);
    let c01 = fetch(x0, y1);
    let c11 = fetch(x1, y1);
    let mut out = [0.0_f32; 4];
    for ch in 0..4 {
        let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
        let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
        out[ch] = top + (bot - top) * fy;
    }
    out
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

    #[test]
    fn multi_select_and_select_in_world_rect() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let id1 = board.add_item(a, [0.0, 0.0]);
        let id2 = board.add_item(a, [200.0, 0.0]);
        let id3 = board.add_item(a, [1000.0, 1000.0]);

        board.select(Some(id1));
        assert_eq!(board.selected_count(), 1);
        board.toggle_select(id2);
        assert_eq!(board.selected_ids(), vec![id1, id2]);
        board.toggle_select(id1);
        assert_eq!(board.selected_ids(), vec![id2]);

        let count = board.select_in_world_rect([-60.0, -60.0], [260.0, 60.0]);
        assert_eq!(count, 2);
        assert!(board.selected_ids().contains(&id1));
        assert!(board.selected_ids().contains(&id2));
        assert!(!board.selected_ids().contains(&id3));

        board.clear_selection();
        assert_eq!(board.selected_count(), 0);
    }

    #[test]
    fn lock_prevents_rotation_and_move_selected_by() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let id1 = board.add_item(a, [0.0, 0.0]);
        let id2 = board.add_item(a, [200.0, 0.0]);

        board.select(Some(id1));
        assert!(board.toggle_selected_lock());
        assert!(board.is_selected_locked());
        assert!(!board.rotate_selected_cw());

        // Multi-select locked id1 + unlocked id2; only id2 should move
        board.toggle_select(id2);
        board.move_selected_by([50.0, -20.0]);
        assert_eq!(board.item(id1).expect("id1").position, [0.0, 0.0]);
        assert_eq!(board.item(id2).expect("id2").position, [250.0, -20.0]);
    }

    #[test]
    fn opacity_applies_to_all_selected_and_clamps() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let id1 = board.add_item(a, [0.0, 0.0]);
        let id2 = board.add_item(a, [200.0, 0.0]);
        board.select(Some(id1));
        board.toggle_select(id2);

        assert!(board.set_selected_opacity(0.45));
        assert!((board.selected_opacity() - 0.45).abs() < 1.0e-5);
        assert!((board.item(id2).expect("id2").opacity - 0.45).abs() < 1.0e-5);

        assert!(board.set_selected_opacity(0.01));
        assert!((board.item(id1).expect("id1").opacity - 0.1).abs() < 1.0e-5);
    }

    #[test]
    fn align_grid_arranges_unlocked_items_and_supports_undo() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 100]);
        let id1 = board.add_item(a, [10.0, 10.0]);
        let id2 = board.add_item(a, [20.0, 20.0]);
        let id3 = board.add_item(a, [30.0, 30.0]);
        let id4 = board.add_item(a, [900.0, 900.0]);
        board.select(Some(id4));
        board.toggle_selected_lock();

        assert!(board.align_grid());
        // Locked item stays untouched
        assert_eq!(board.item(id4).expect("id4").position, [900.0, 900.0]);
        // 3 unlocked items => 2 cols x 2 rows
        let p1 = board.item(id1).expect("id1").position;
        let p2 = board.item(id2).expect("id2").position;
        let p3 = board.item(id3).expect("id3").position;
        assert!((p1[1] - p2[1]).abs() < 1.0e-3);
        assert!((p2[0] - p1[0] - 128.0).abs() < 1.0e-3);
        assert!((p3[0] - p1[0]).abs() < 1.0e-3);
        assert!((p3[1] - p1[1] - 128.0).abs() < 1.0e-3);

        assert!(board.undo());
        assert_eq!(board.item(id1).expect("id1").position, [10.0, 10.0]);
    }

    #[test]
    fn align_selected_left_and_top_align_unlocked_items() {
        let mut board = Board::new();
        let a = board.add_asset(PathBuf::from("a.png"), [100, 80]);
        let b = board.add_asset(PathBuf::from("b.png"), [200, 120]);
        let id1 = board.add_item(a, [0.0, 0.0]); // bounds [-50,-40]..[50,40]
        let id2 = board.add_item(b, [300.0, 150.0]); // bounds [200,90]..[400,210]

        board.select(Some(id1));
        assert!(!board.align_selected_left());
        board.toggle_select(id2);

        assert!(board.align_selected_left());
        let (min1, _) = board.item_bounds(board.item(id1).expect("id1"));
        let (min2, _) = board.item_bounds(board.item(id2).expect("id2"));
        assert!((min1[0] - min2[0]).abs() < 1.0e-3);

        assert!(board.align_selected_top());
        let (min1, _) = board.item_bounds(board.item(id1).expect("id1"));
        let (min2, _) = board.item_bounds(board.item(id2).expect("id2"));
        assert!((min1[1] - min2[1]).abs() < 1.0e-3);
    }

    #[test]
    fn export_composite_png_writes_valid_png() {
        let dir = std::env::temp_dir().join(format!(
            "refcanvas-export-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let src_path = dir.join("red.png");
        let src = refcanvas_media::solid_rgba(64, 32, [220, 40, 40, 255]);
        let bytes = refcanvas_media::encode_png(&src).expect("encode src");
        std::fs::write(&src_path, bytes).expect("write src");

        let mut board = Board::new();
        let a = board.add_asset(src_path, [64, 32]);
        board.add_item(a, [0.0, 0.0]);
        let out_path = dir.join("board.png");
        let (w, h) = board.export_composite_png(&out_path).expect("export");
        assert_eq!((w, h), (144, 112)); // 64+80, 32+80
        let decoded = refcanvas_media::decode_file(&out_path).expect("decode exported");
        assert_eq!((decoded.width, decoded.height), (144, 112));
        // Center pixel should be red; corner pixel should be #0E0F12
        let center_idx = ((h / 2) * w + (w / 2)) as usize * 4;
        assert!(decoded.pixels[center_idx] > 200);
        assert_eq!(&decoded.pixels[0..4], &[0x0E, 0x0F, 0x12, 0xFF]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
