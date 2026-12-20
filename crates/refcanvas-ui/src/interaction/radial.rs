//! 右键 8 方向径向菜单（M4-T1）：按住右键拖动超过死区即扇形展开常用操作，松开即触发。
//!
//! 状态机与几何计算是纯逻辑（[`sector_of`] / [`RadialMenuState`]），`egui` 只负责把结果画出来，
//! 因此无需切换工具栏模式即可完成全部常用操作。

use refcanvas_core::BoardItemId;

/// 死区半径（逻辑像素）：拖动距离小于该值视为普通右键点击，不展开菜单。
pub const DEAD_ZONE_PX: f32 = 24.0;
/// 菜单扇形半径（逻辑像素）。
pub const RADIAL_RADIUS: f32 = 132.0;
/// 菜单项数量（8 方向）。
pub const SECTOR_COUNT: usize = 8;

/// 径向菜单可触发的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialAction {
    /// 自适应全画布（`Space` 等价）。
    FitView,
    /// 重置缩放。
    ResetZoom,
    /// 切换仿色对比浮层（`M` 等价）。
    ToggleLut,
    /// 复制选中条目。
    Duplicate,
    /// 把选中条目的源文件移入回收站。
    DeleteToTrash,
    /// 新建 Markdown 便签。
    NewNote,
    /// 切换透明鼠标穿透模式。
    ToggleClickThrough,
    /// 导出 `.cube` LUT。
    ExportCube,
}

impl RadialAction {
    /// 按方向索引（0 = 正上，顺时针）排列的 8 个操作。
    pub const ALL: [Self; SECTOR_COUNT] = [
        Self::FitView,
        Self::ToggleLut,
        Self::ExportCube,
        Self::Duplicate,
        Self::NewNote,
        Self::DeleteToTrash,
        Self::ToggleClickThrough,
        Self::ResetZoom,
    ];

    /// 中文标签（菜单绘制与状态栏提示）。
    pub fn label(self) -> &'static str {
        match self {
            Self::FitView => "自适应视图",
            Self::ResetZoom => "重置缩放",
            Self::ToggleLut => "仿色对比",
            Self::Duplicate => "复制条目",
            Self::DeleteToTrash => "移入回收站",
            Self::NewNote => "新建便签",
            Self::ToggleClickThrough => "透明穿透",
            Self::ExportCube => "导出 LUT",
        }
    }

    /// 由方向索引取操作。
    pub fn from_sector(sector: usize) -> Self {
        Self::ALL[sector % SECTOR_COUNT]
    }
}

/// 由相对菜单中心的位移求方向索引（0 = 正上，顺时针）；未超出死区返回 `None`。
pub fn sector_of(delta: [f32; 2], dead_zone: f32) -> Option<usize> {
    let distance = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
    if !distance.is_finite() || distance < dead_zone.max(0.0) {
        return None;
    }
    // 屏幕坐标 y 向下：atan2(dy, dx) 中正上方为 -90°。
    let angle = delta[1].atan2(delta[0]).to_degrees();
    let shifted = (angle + 90.0).rem_euclid(360.0);
    let sector = ((shifted + 22.5) / 45.0).floor() as usize % SECTOR_COUNT;
    Some(sector)
}

/// 某个扇区中心相对菜单中心的偏移（用于绘制图标）。
pub fn sector_center(sector: usize, radius: f32) -> [f32; 2] {
    let angle = (-90.0 + 45.0 * sector as f32).to_radians();
    [angle.cos() * radius, angle.sin() * radius]
}

/// 径向菜单状态机（渲染线程独占）。
#[derive(Debug, Clone, PartialEq)]
pub struct RadialMenuState {
    tracking: bool,
    open: bool,
    origin: [f32; 2],
    pointer: [f32; 2],
    sector: Option<usize>,
    target: Option<BoardItemId>,
    dead_zone: f32,
}

impl Default for RadialMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl RadialMenuState {
    /// 创建关闭状态的菜单。
    pub fn new() -> Self {
        Self {
            tracking: false,
            open: false,
            origin: [0.0, 0.0],
            pointer: [0.0, 0.0],
            sector: None,
            target: None,
            dead_zone: DEAD_ZONE_PX,
        }
    }

    /// 菜单是否已展开（越过死区）。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 右键是否仍处于按下状态（按下后到松开前持续跟踪指针）。
    pub fn is_tracking(&self) -> bool {
        self.tracking
    }

    /// 菜单中心（右键按下的位置）。
    pub fn origin(&self) -> [f32; 2] {
        self.origin
    }

    /// 当前指针位置。
    pub fn pointer(&self) -> [f32; 2] {
        self.pointer
    }

    /// 当前命中的扇区索引。
    pub fn sector(&self) -> Option<usize> {
        self.sector
    }

    /// 当前悬停的操作。
    pub fn hovered(&self) -> Option<RadialAction> {
        self.sector.map(RadialAction::from_sector)
    }

    /// 菜单作用的目标条目（右键按下时命中的条目）。
    pub fn target(&self) -> Option<BoardItemId> {
        self.target
    }

    /// 自定义死区（测试或高分屏用）。
    pub fn set_dead_zone(&mut self, dead_zone: f32) {
        self.dead_zone = dead_zone.max(0.0);
    }

    /// 右键按下：记录中心与目标条目，菜单尚未展开。
    pub fn on_press(&mut self, pos: [f32; 2], target: Option<BoardItemId>) {
        self.tracking = true;
        self.origin = pos;
        self.pointer = pos;
        self.sector = None;
        self.target = target;
        self.open = false;
    }

    /// 指针移动：越过死区即展开并更新命中扇区。
    pub fn on_move(&mut self, pos: [f32; 2]) {
        self.pointer = pos;
        let delta = [pos[0] - self.origin[0], pos[1] - self.origin[1]];
        match sector_of(delta, self.dead_zone) {
            Some(sector) => {
                self.open = true;
                self.sector = Some(sector);
            }
            None => {
                self.open = false;
                self.sector = None;
            }
        }
    }

    /// 右键松开：返回触发的操作（未越过死区时返回 `None` 且不关闭菜单语义）。
    pub fn on_release(&mut self) -> Option<RadialAction> {
        let action = self.hovered();
        self.reset();
        action
    }

    /// 关闭并清空状态（`Esc` 或失去焦点）。
    pub fn cancel(&mut self) {
        self.reset();
    }

    fn reset(&mut self) {
        self.tracking = false;
        self.open = false;
        self.sector = None;
        self.target = None;
        self.pointer = self.origin;
    }
}

/// 用 `egui` 画笔绘制已展开的径向菜单（深色磨砂环形盘 + 柔和外阴影 + 顶部微高光 + 8 扇区胶囊）。
pub fn paint_radial_menu(painter: &egui::Painter, state: &RadialMenuState) {
    if !state.is_open() {
        return;
    }
    let origin = state.origin();
    let center = egui::pos2(origin[0], origin[1]);
    let outer_r = RADIAL_RADIUS + 20.0;

    // 柔和分层外阴影环
    painter.circle_filled(
        egui::pos2(center.x, center.y + 8.0),
        outer_r + 10.0,
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 56),
    );
    painter.circle_filled(
        egui::pos2(center.x, center.y + 4.0),
        outer_r + 4.0,
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 88),
    );

    // 深色磨砂外盘底色与极细描边
    painter.circle_filled(center, outer_r, crate::theme::BG_GLASS_CARD);
    painter.circle_stroke(
        center,
        outer_r,
        egui::Stroke::new(1.0, crate::theme::BORDER_STRONG),
    );
    // 顶部微高光圆弧（macOS 玻璃质感）
    let arc_pts: Vec<egui::Pos2> = (0..=28)
        .map(|i| {
            let t = i as f32 / 28.0;
            let a = (-150.0 + 120.0 * t).to_radians();
            egui::pos2(
                center.x + a.cos() * (outer_r - 1.25),
                center.y + a.sin() * (outer_r - 1.25),
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        arc_pts,
        egui::Stroke::new(1.0, crate::theme::GLASS_SPECULAR),
    ));

    // 极淡 8 方向放射细线（每 45° 偏移 22.5°）
    for idx in 0..SECTOR_COUNT {
        let angle = (-90.0 + 45.0 * idx as f32 + 22.5).to_radians();
        let inner = egui::pos2(
            center.x + angle.cos() * (DEAD_ZONE_PX + 2.0),
            center.y + angle.sin() * (DEAD_ZONE_PX + 2.0),
        );
        let outer = egui::pos2(
            center.x + angle.cos() * (outer_r - 2.0),
            center.y + angle.sin() * (outer_r - 2.0),
        );
        painter.line_segment(
            [inner, outer],
            egui::Stroke::new(1.0, crate::theme::HAIRLINE),
        );
    }

    // 中心死区小圆盘与 EMERALD 指针引导线
    let pointer = state.pointer();
    let cursor = egui::pos2(pointer[0], pointer[1]);
    painter.line_segment(
        [center, cursor],
        egui::Stroke::new(1.5, crate::theme::EMERALD),
    );
    painter.circle_filled(center, DEAD_ZONE_PX, crate::theme::BG_ELEVATED);
    painter.circle_stroke(
        center,
        DEAD_ZONE_PX,
        egui::Stroke::new(1.0, crate::theme::BORDER_STRONG),
    );
    painter.circle_filled(center, 3.0, crate::theme::EMERALD);

    // 8 方向标签与悬停玻璃高亮胶囊
    for sector in 0..SECTOR_COUNT {
        let action = RadialAction::from_sector(sector);
        let offset = sector_center(sector, RADIAL_RADIUS * 0.68);
        let position = egui::pos2(center.x + offset[0], center.y + offset[1]);
        let hovered = state.sector() == Some(sector);
        let pill_rect = egui::Rect::from_center_size(position, egui::vec2(82.0, 26.0));
        if hovered {
            crate::theme::paint_glass_card(
                painter,
                pill_rect,
                13,
                crate::theme::EMERALD_SOFT,
                crate::theme::EMERALD_BORDER,
            );
        }
        let color = if hovered {
            crate::theme::TEXT_PRIMARY
        } else {
            crate::theme::TEXT_SECONDARY
        };
        painter.text(
            position,
            egui::Align2::CENTER_CENTER,
            action.label(),
            egui::FontId::proportional(if hovered { 12.0 } else { 11.5 }),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_zone_suppresses_menu() {
        assert_eq!(sector_of([0.0, 0.0], DEAD_ZONE_PX), None);
        assert_eq!(sector_of([10.0, 10.0], DEAD_ZONE_PX), None);
        assert_eq!(sector_of([DEAD_ZONE_PX, 0.0], DEAD_ZONE_PX), Some(2));
        assert_eq!(sector_of([f32::NAN, 0.0], DEAD_ZONE_PX), None);
    }

    #[test]
    fn eight_directions_map_clockwise_from_up() {
        let d = 100.0_f32;
        assert_eq!(sector_of([0.0, -d], DEAD_ZONE_PX), Some(0), "正上");
        assert_eq!(sector_of([d, -d], DEAD_ZONE_PX), Some(1), "右上");
        assert_eq!(sector_of([d, 0.0], DEAD_ZONE_PX), Some(2), "正右");
        assert_eq!(sector_of([d, d], DEAD_ZONE_PX), Some(3), "右下");
        assert_eq!(sector_of([0.0, d], DEAD_ZONE_PX), Some(4), "正下");
        assert_eq!(sector_of([-d, d], DEAD_ZONE_PX), Some(5), "左下");
        assert_eq!(sector_of([-d, 0.0], DEAD_ZONE_PX), Some(6), "正左");
        assert_eq!(sector_of([-d, -d], DEAD_ZONE_PX), Some(7), "左上");
    }

    #[test]
    fn sector_centers_are_symmetric() {
        let up = sector_center(0, 100.0);
        assert!(up[0].abs() < 1.0e-3 && (up[1] + 100.0).abs() < 1.0e-3);
        let right = sector_center(2, 100.0);
        assert!((right[0] - 100.0).abs() < 1.0e-3 && right[1].abs() < 1.0e-3);
        let down = sector_center(4, 100.0);
        assert!((down[1] - 100.0).abs() < 1.0e-3);
    }

    #[test]
    fn every_sector_has_a_unique_action_and_label() {
        let mut labels = Vec::new();
        for action in RadialAction::ALL {
            labels.push(action.label());
            assert!(!action.label().is_empty());
        }
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), SECTOR_COUNT, "8 个方向必须是不同操作");
        assert_eq!(
            RadialAction::from_sector(SECTOR_COUNT),
            RadialAction::from_sector(0)
        );
    }

    #[test]
    fn press_move_release_triggers_action() {
        let mut menu = RadialMenuState::new();
        menu.on_press([400.0, 300.0], Some(BoardItemId(9)));
        assert!(!menu.is_open());
        assert_eq!(menu.target(), Some(BoardItemId(9)));

        // 死区内移动：不展开。
        menu.on_move([405.0, 302.0]);
        assert!(!menu.is_open());
        assert_eq!(menu.hovered(), None);

        // 向右上拖出死区：命中右上扇区。
        menu.on_move([500.0, 200.0]);
        assert!(menu.is_open());
        assert_eq!(menu.sector(), Some(1));
        assert_eq!(menu.hovered(), Some(RadialAction::from_sector(1)));

        let action = menu.on_release();
        assert_eq!(action, Some(RadialAction::from_sector(1)));
        assert!(!menu.is_open(), "松开后菜单必须收起");
        assert_eq!(menu.target(), None);
    }

    #[test]
    fn tracking_flag_follows_press_and_release() {
        let mut menu = RadialMenuState::new();
        assert!(!menu.is_tracking());
        menu.on_press([10.0, 10.0], None);
        assert!(menu.is_tracking());
        menu.on_move([10.0, 200.0]);
        assert!(menu.is_tracking() && menu.is_open());
        let _ = menu.on_release();
        assert!(!menu.is_tracking());
        menu.on_press([10.0, 10.0], None);
        menu.cancel();
        assert!(!menu.is_tracking());
    }

    #[test]
    fn release_within_dead_zone_triggers_nothing() {
        let mut menu = RadialMenuState::new();
        menu.on_press([100.0, 100.0], None);
        menu.on_move([104.0, 104.0]);
        assert_eq!(menu.on_release(), None);
        assert!(!menu.is_open());
    }

    #[test]
    fn moving_back_into_dead_zone_cancels_highlight() {
        let mut menu = RadialMenuState::new();
        menu.on_press([0.0, 0.0], None);
        menu.on_move([0.0, -100.0]);
        assert!(menu.is_open());
        menu.on_move([2.0, -2.0]);
        assert!(!menu.is_open());
        assert_eq!(menu.sector(), None);
    }

    #[test]
    fn cancel_closes_menu_without_action() {
        let mut menu = RadialMenuState::new();
        menu.on_press([10.0, 10.0], Some(BoardItemId(3)));
        menu.on_move([10.0, 120.0]);
        assert!(menu.is_open());
        menu.cancel();
        assert!(!menu.is_open());
        assert_eq!(menu.on_release(), None);
    }
}
