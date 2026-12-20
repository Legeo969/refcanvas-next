//! PureRef 风格无模式画布手势：拖拽平移、光标锚定缩放、`Space` 聚焦自适应。
//!
//! 手势只产出 [`CameraAction`]，由应用层作用于相机（本 crate 不依赖 render crate）：
//! - 主键 / 中键拖拽（且未落在 UI 上）= 平移；
//! - 滚轮 = 以光标为锚点缩放；
//! - `Space` 单击 = 聚焦选中项或全画布自适应。

use refcanvas_core::{BoardItemId, CameraDampingMode};

/// 每行滚轮（约 120 单位）对应的缩放倍率。
const ZOOM_PER_LINE: f32 = 1.12;

/// 画布手势输入（每帧由应用层从 egui 输入中提取）。
#[derive(Debug, Clone, Default)]
pub struct CanvasInput {
    /// 指针是否在画布区域（逻辑像素坐标）。
    pub pointer: Option<[f32; 2]>,
    /// 本帧主键或中键拖拽位移（逻辑像素）。
    pub drag_delta: [f32; 2],
    /// 本帧滚轮滚动量（逻辑像素，向上为正）。
    pub scroll_y: f32,
    /// 本帧是否按下 `Space`（单击触发聚焦）。
    pub focus_pressed: bool,
    /// 本帧画布上的主键按下位置（逻辑像素），用于即时选中并启动条目拖动。
    pub primary_pressed: Option<[f32; 2]>,
    /// 本帧画布上的主键单击位置（逻辑像素），用于拾取条目。
    pub click: Option<[f32; 2]>,
}

/// 手势产出的相机动作（由应用层按顺序应用到 `Camera`）。
#[derive(Debug, Clone, PartialEq)]
pub enum CameraAction {
    /// 按屏幕像素增量平移。
    PanScreen([f32; 2]),
    /// 以屏幕坐标 `anchor` 为锚点缩放 `factor` 倍。
    ZoomAt {
        /// 锚点（逻辑像素）。
        anchor: [f32; 2],
        /// 缩放倍率。
        factor: f32,
    },
    /// 聚焦世界矩形（选中项）。
    FocusRect {
        /// 世界 AABB 最小角。
        min: [f32; 2],
        /// 世界 AABB 最大角。
        max: [f32; 2],
    },
    /// 回到默认视图。
    Reset,
}

/// 画布点击拾取目标（世界坐标）。
#[derive(Debug, Clone, Copy)]
pub struct HitTarget {
    /// 条目标识。
    pub id: BoardItemId,
    /// 条目中心（世界坐标）。
    pub center: [f32; 2],
    /// 条目世界尺寸 `[宽, 高]`。
    pub size: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
}

/// 从 egui 输入中采集画布手势（指针落在 UI 面板上时不产生画布手势）。
pub fn collect_input(ctx: &egui::Context) -> CanvasInput {
    let over_ui = ctx.egui_wants_pointer_input();
    let typing = ctx.egui_wants_keyboard_input();
    ctx.input(|i| {
        let pointer = if over_ui {
            None
        } else {
            i.pointer.latest_pos().map(|p| [p.x, p.y])
        };
        let primary_drag = i.pointer.button_down(egui::PointerButton::Primary);
        let dragging = !over_ui && (i.pointer.middle_down() || primary_drag);
        let drag_delta = if dragging {
            let delta = i.pointer.delta();
            [delta.x, delta.y]
        } else {
            [0.0, 0.0]
        };
        let scroll_y = if over_ui {
            0.0
        } else {
            i.smooth_scroll_delta.y
        };
        let focus_pressed = !over_ui && !typing && i.key_pressed(egui::Key::Space) && !primary_drag;
        let primary_pressed = if !over_ui && i.pointer.button_pressed(egui::PointerButton::Primary)
        {
            i.pointer
                .interact_pos()
                .or(i.pointer.latest_pos())
                .map(|p| [p.x, p.y])
        } else {
            None
        };
        let click = if !over_ui && i.pointer.primary_clicked() {
            i.pointer.interact_pos().map(|p| [p.x, p.y])
        } else {
            None
        };
        CanvasInput {
            pointer,
            drag_delta,
            scroll_y,
            focus_pressed,
            primary_pressed,
            click,
        }
    })
}

/// 拾取世界坐标点下最上层的条目（`targets` 按绘制顺序排列，后者在上）。
pub fn hit_test(targets: &[HitTarget], world: [f32; 2]) -> Option<BoardItemId> {
    for target in targets.iter().rev() {
        let dx = world[0] - target.center[0];
        let dy = world[1] - target.center[1];
        let (sin, cos) = target.rotation.sin_cos();
        let local_x = dx * cos + dy * sin;
        let local_y = -dx * sin + dy * cos;
        if local_x.abs() <= target.size[0] * 0.5 && local_y.abs() <= target.size[1] * 0.5 {
            return Some(target.id);
        }
    }
    None
}

/// 手势控制器：保存需要跨帧保持的拖拽状态。
#[derive(Debug, Clone, Default)]
pub struct GestureController {
    panning: bool,
}

impl GestureController {
    /// 创建手势控制器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 采集本帧画布输入（Apple 重构版入口，等价于 [`collect_input`]）。
    pub fn collect_input(ctx: &egui::Context) -> CanvasInput {
        collect_input(ctx)
    }

    /// 当前是否处于拖拽平移状态。
    pub fn is_panning(&self) -> bool {
        self.panning
    }

    /// 处理一帧手势输入，产出要应用到相机的动作序列。
    ///
    /// - `viewport`：视口逻辑尺寸（用于无指针时以视口中心为缩放锚点）；
    /// - `focus_rect`：`Space` 聚焦时的目标世界 AABB（选中项或全画布），`None` 时回到默认视图。
    pub fn handle(
        &mut self,
        input: &CanvasInput,
        viewport: [f32; 2],
        focus_rect: Option<([f32; 2], [f32; 2])>,
    ) -> Vec<CameraAction> {
        let mut actions = Vec::new();
        if input.drag_delta != [0.0, 0.0] {
            self.panning = true;
            actions.push(CameraAction::PanScreen(input.drag_delta));
        } else {
            self.panning = false;
        }

        if input.scroll_y != 0.0 {
            let anchor = input
                .pointer
                .unwrap_or_else(|| [viewport[0] * 0.5, viewport[1] * 0.5]);
            let lines = input.scroll_y / 40.0;
            actions.push(CameraAction::ZoomAt {
                anchor,
                factor: ZOOM_PER_LINE.powf(lines),
            });
        }

        if input.focus_pressed {
            match focus_rect {
                Some((min, max)) => actions.push(CameraAction::FocusRect { min, max }),
                None => actions.push(CameraAction::Reset),
            }
        }
        actions
    }

    /// 计算阻尼模式的下一档（弹簧丝滑 <-> 零阻尼瞬时）。
    pub fn next_damping_mode(current: CameraDampingMode) -> CameraDampingMode {
        match current {
            CameraDampingMode::SpringSmooth => CameraDampingMode::InstantZeroDamping,
            CameraDampingMode::InstantZeroDamping => CameraDampingMode::SpringSmooth,
        }
    }
}

pub mod crop;
pub mod magnifier;
pub mod note;
pub mod radial;
pub mod snap;

pub use crop::{CropSession, FULL_CROP_UV, MIN_CROP_SPAN, clamp_crop_uv, crop_uv_from_marquee};
pub use magnifier::{
    ColorReadout, MAGNIFIER_RADIUS, MagnifierView, build_view, color_readout, linear_to_srgb,
    magnifier_source_rect, paint_magnifier, rgba_to_hex, sample_grid, srgb_to_linear,
    to_picker_sample,
};
pub use note::{MarkdownLine, NoteBoard, NoteCard, NoteOutput, parse_markdown};
pub use radial::{
    DEAD_ZONE_PX, RADIAL_RADIUS, RadialAction, RadialMenuState, paint_radial_menu, sector_center,
    sector_of,
};
pub use snap::{SnapCandidate, SnapConfig, SnapOutcome, SnapRect, snap_move, snap_resize};

/// 修饰键状态：按住 `C` 裁切 / 按住 `S` 吸色 / 按住 `Alt` 接管穿透窗口。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InteractionModifiers {
    /// 是否按住 `C`（无模式裁切）。
    pub crop_held: bool,
    /// 是否按住 `S`（像素放大镜吸色）。
    pub picker_held: bool,
    /// 是否按住 `Alt`（临时接管透明穿透窗口）。
    pub alt_held: bool,
}

/// 从 `egui` 输入采集修饰键状态（面板上有输入焦点时仍允许吸色 / 裁切）。
pub fn collect_modifiers(ctx: &egui::Context) -> InteractionModifiers {
    let typing = ctx.egui_wants_keyboard_input();
    ctx.input(|input| InteractionModifiers {
        crop_held: !typing && input.key_down(egui::Key::C),
        picker_held: !typing && input.key_down(egui::Key::S),
        alt_held: input.modifiers.alt,
    })
}

/// 一帧交互产出：应用层据此修改白板条目、相机与窗口状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InteractionOutput {
    /// 径向菜单松手触发的操作。
    pub radial_action: Option<RadialAction>,
    /// 该操作作用的条目。
    pub radial_target: Option<BoardItemId>,
    /// 当前是否处于无模式裁切中。
    pub crop_active: bool,
    /// 当前是否按住吸色键。
    pub picker_held: bool,
    /// 单击复制到的色值（`#RRGGBB`）。
    pub copied_color: Option<String>,
    /// 便签输出（编辑 / 关闭 / 切换状态）。
    pub notes: NoteOutput,
}

/// 交互状态集合（渲染线程独占，不使用全局共享状态）。
#[derive(Debug, Default)]
pub struct InteractionState {
    /// 右键径向菜单。
    pub radial: RadialMenuState,
    /// 无模式裁切会话。
    pub crop: CropSession,
    /// Markdown 便签板。
    pub notes: NoteBoard,
    /// 本帧放大镜视图（由应用层按像素缓冲采样后写入）。
    pub magnifier: Option<MagnifierView>,
    /// 径向菜单作用的目标条目（应用层每帧写入当前选中项）。
    pub radial_target: Option<BoardItemId>,
}

/// Apple 重构版命名：与 [`InteractionState`] 等价的交互控制器。
pub type InteractionController = InteractionState;

impl InteractionState {
    /// 创建空的交互状态。
    pub fn new() -> Self {
        Self::default()
    }

    /// 运行一帧交互：右键径向菜单、吸色放大镜与便签卡片。
    ///
    /// 手势互不冲突：径向菜单只看右键，吸色只看 `S` + 左键单击，便签是独立浮窗。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        modifiers: InteractionModifiers,
    ) -> InteractionOutput {
        let mut output = InteractionOutput {
            crop_active: self.crop.is_active(),
            picker_held: modifiers.picker_held,
            ..InteractionOutput::default()
        };

        let (pressed, released, pointer, escape, primary_clicked) = ui.input(|input| {
            (
                input.pointer.button_pressed(egui::PointerButton::Secondary),
                input
                    .pointer
                    .button_released(egui::PointerButton::Secondary),
                input.pointer.latest_pos().map(|pos| [pos.x, pos.y]),
                input.key_pressed(egui::Key::Escape),
                input.pointer.primary_clicked(),
            )
        });

        if pressed && let Some(pos) = pointer {
            self.radial.on_press(pos, self.radial_target);
        }
        if let Some(pos) = pointer
            && self.radial.is_tracking()
        {
            self.radial.on_move(pos);
        }
        if escape {
            self.radial.cancel();
        }
        if released {
            output.radial_target = self.radial.target();
            output.radial_action = self.radial.on_release();
        }
        paint_radial_menu(ui.painter(), &self.radial);

        if modifiers.picker_held
            && let Some(view) = self.magnifier.as_ref()
        {
            paint_magnifier(ui, view, 14.0);
            if primary_clicked {
                output.copied_color = Some(view.readout.hex.clone());
            }
        }

        output.notes = self.notes.show(ui);
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_emits_pan_action() {
        let mut gestures = GestureController::new();
        let input = CanvasInput {
            pointer: Some([640.0, 360.0]),
            drag_delta: [120.0, -60.0],
            ..Default::default()
        };
        let actions = gestures.handle(&input, [1280.0, 720.0], None);
        assert!(gestures.is_panning());
        assert_eq!(actions, vec![CameraAction::PanScreen([120.0, -60.0])]);
    }

    #[test]
    fn wheel_zoom_uses_pointer_as_anchor() {
        let mut gestures = GestureController::new();
        let input = CanvasInput {
            pointer: Some([900.0, 200.0]),
            scroll_y: 120.0,
            ..Default::default()
        };
        let actions = gestures.handle(&input, [1280.0, 720.0], None);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            CameraAction::ZoomAt { anchor, factor } => {
                assert_eq!(*anchor, [900.0, 200.0]);
                assert!(*factor > 1.0, "scroll up must zoom in, got {factor}");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn wheel_without_pointer_uses_viewport_center() {
        let mut gestures = GestureController::new();
        let input = CanvasInput {
            scroll_y: -40.0,
            ..Default::default()
        };
        let actions = gestures.handle(&input, [1280.0, 720.0], None);
        assert_eq!(
            actions,
            vec![CameraAction::ZoomAt {
                anchor: [640.0, 360.0],
                factor: ZOOM_PER_LINE.powf(-1.0),
            }]
        );
    }

    #[test]
    fn space_focus_emits_focus_or_reset() {
        let mut gestures = GestureController::new();
        let input = CanvasInput {
            focus_pressed: true,
            ..Default::default()
        };
        assert_eq!(
            gestures.handle(
                &input,
                [1280.0, 720.0],
                Some(([-100.0, -50.0], [100.0, 50.0]))
            ),
            vec![CameraAction::FocusRect {
                min: [-100.0, -50.0],
                max: [100.0, 50.0]
            }]
        );
        assert_eq!(
            gestures.handle(&input, [1280.0, 720.0], None),
            vec![CameraAction::Reset]
        );
    }

    #[test]
    fn idle_frame_emits_no_actions_and_clears_panning() {
        let mut gestures = GestureController::new();
        let drag = CanvasInput {
            drag_delta: [10.0, 0.0],
            ..Default::default()
        };
        gestures.handle(&drag, [800.0, 600.0], None);
        assert!(gestures.is_panning());
        let actions = gestures.handle(&CanvasInput::default(), [800.0, 600.0], None);
        assert!(actions.is_empty());
        assert!(!gestures.is_panning());
    }

    #[test]
    fn hit_test_returns_topmost_rotated_item() {
        let targets = [
            HitTarget {
                id: BoardItemId(1),
                center: [0.0, 0.0],
                size: [100.0, 100.0],
                rotation: 0.0,
            },
            HitTarget {
                id: BoardItemId(2),
                center: [200.0, 0.0],
                size: [100.0, 100.0],
                rotation: std::f32::consts::FRAC_PI_4,
            },
        ];
        assert_eq!(hit_test(&targets, [0.0, 0.0]), Some(BoardItemId(1)));
        // 旋转 45 度的正方形，中心点命中 2 号；角落 (245,45) 在旋转后的菱形之外。
        assert_eq!(hit_test(&targets, [200.0, 0.0]), Some(BoardItemId(2)));
        assert_eq!(hit_test(&targets, [245.0, 45.0]), None);
        assert_eq!(hit_test(&targets, [-500.0, -500.0]), None);
    }

    #[test]
    fn hit_test_prefers_later_drawn_item_on_overlap() {
        let targets = [
            HitTarget {
                id: BoardItemId(1),
                center: [0.0, 0.0],
                size: [100.0, 100.0],
                rotation: 0.0,
            },
            HitTarget {
                id: BoardItemId(2),
                center: [20.0, 0.0],
                size: [100.0, 100.0],
                rotation: 0.0,
            },
        ];
        assert_eq!(hit_test(&targets, [10.0, 0.0]), Some(BoardItemId(2)));
        assert_eq!(hit_test(&targets, [-40.0, 0.0]), Some(BoardItemId(1)));
    }

    #[test]
    fn next_damping_mode_toggles() {
        assert_eq!(
            GestureController::next_damping_mode(CameraDampingMode::SpringSmooth),
            CameraDampingMode::InstantZeroDamping
        );
        assert_eq!(
            GestureController::next_damping_mode(CameraDampingMode::InstantZeroDamping),
            CameraDampingMode::SpringSmooth
        );
    }
}
