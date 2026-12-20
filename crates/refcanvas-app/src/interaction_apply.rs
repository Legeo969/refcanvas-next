//! M4 交互落地：把 `refcanvas-ui::interaction` 的纯逻辑结果作用到白板、相机与窗口。
//!
//! 覆盖径向菜单动作、无模式裁切（按住 `C`）、像素吸色放大镜（按住 `S`）、
//! Figma 磁吸拖动与 Markdown 便签；全部状态都在 [`BoardWindow`] 内，无全局共享。

use crate::{App, BoardWindow, ItemDrag, SNAP_THRESHOLD_PX};
use refcanvas_core::{BoardItemId, SnapGuide};
use refcanvas_ui::CanvasInput;
use refcanvas_ui::interaction::{
    InteractionOutput, MAGNIFIER_RADIUS, RadialAction, SnapConfig, SnapRect, build_view, snap_move,
    to_picker_sample,
};

impl App {
    /// 应用一帧交互输出：径向菜单、吸色复制、便签与 `Alt` 临时接管。
    pub fn apply_interaction(
        &mut self,
        bw: &mut BoardWindow,
        output: &InteractionOutput,
        viewport_width: f32,
    ) {
        if let Some(action) = output.radial_action {
            self.apply_radial_action(bw, action, output.radial_target, viewport_width);
        }
        if let Some(hex) = &output.copied_color {
            bw.status_message = Some(format!("已复制色值 {hex}"));
        }
        // `Alt` 或鼠标移入顶部 44px 标题栏安全区时，自动恢复可点击，绝不锁死窗口。
        if bw.chrome.is_click_through() {
            let want_interactive =
                refcanvas_win::window::is_alt_key_down() || is_cursor_in_top_bar(&bw.window);
            if bw.chrome.on_alt(want_interactive)
                && let Err(err) = apply_window_chrome(bw)
            {
                bw.status_message = Some(format!("窗口样式切换失败: {err}"));
            }
        }
    }

    /// 切换窗口透明鼠标穿透与置顶悬浮模式（使用 winit 原生安全接口，兼容无重定向位图与 Vulkan 交换链）。
    pub fn toggle_click_through(bw: &mut BoardWindow) {
        let next = !bw.chrome.is_click_through();
        bw.chrome.set_click_through(next);
        bw.chrome.set_topmost(next);
        match apply_window_chrome(bw) {
            Ok(()) => {
                bw.status_message = Some(if next {
                    "置顶穿透悬浮已开启（鼠标移至顶部标题栏或按住 Alt 可随时接管/关闭）".to_string()
                } else {
                    "置顶穿透悬浮已关闭".to_string()
                });
            }
            Err(err) => {
                bw.chrome.set_click_through(!next);
                bw.chrome.set_topmost(!next);
                bw.status_message = Some(format!("穿透悬浮切换失败: {err}"));
            }
        }
    }

    /// 执行径向菜单动作。
    fn apply_radial_action(
        &mut self,
        bw: &mut BoardWindow,
        action: RadialAction,
        target: Option<BoardItemId>,
        viewport_width: f32,
    ) {
        let _ = viewport_width;
        match action {
            RadialAction::FitView => {
                if let Some((min, max)) = bw.board.focus_rect() {
                    bw.camera.focus_world_rect(min, max, 0.9);
                } else {
                    bw.camera.reset();
                }
                bw.status_message = Some("已自适应视图".to_string());
            }
            RadialAction::ResetZoom => {
                bw.camera.reset();
                bw.status_message = Some("已重置缩放".to_string());
            }
            RadialAction::ToggleLut => {
                bw.ui.color.toggle();
                bw.status_message = Some("仿色对比浮层已切换".to_string());
            }
            RadialAction::Duplicate => {
                let id = target.or_else(|| bw.board.selected());
                match id.and_then(|id| bw.board.duplicate_item(id, [24.0, 24.0])) {
                    Some(new_id) => {
                        bw.board.select(Some(new_id));
                        bw.status_message = Some("已复制条目".to_string());
                    }
                    None => bw.status_message = Some("没有可复制的条目".to_string()),
                }
            }
            RadialAction::DeleteToTrash => {
                let id = target.or_else(|| bw.board.selected());
                let Some(id) = id else {
                    bw.status_message = Some("没有选中的条目".to_string());
                    return;
                };
                let path = bw
                    .board
                    .item(id)
                    .and_then(|item| bw.board.asset(item.asset))
                    .map(|entry| entry.path.clone());
                if let Some(path) = path {
                    match refcanvas_win::shell::move_to_trash(&path) {
                        Ok(()) => {
                            bw.board.remove_item(id);
                            bw.status_message = Some(format!("已移入回收站：{}", path.display()));
                        }
                        Err(err) => {
                            bw.status_message = Some(format!("移入回收站失败: {err}"));
                        }
                    }
                } else {
                    bw.board.remove_item(id);
                    bw.status_message = Some("条目已从画布移除".to_string());
                }
            }
            RadialAction::NewNote => {
                let origin = bw.ui.interaction.radial.origin();
                let spawn_pos = if origin[0] > 1.0 || origin[1] > 1.0 {
                    origin
                } else {
                    let vp = bw.camera.viewport();
                    [vp[0] * 0.5 - 120.0, vp[1] * 0.5 - 80.0]
                };
                let note = bw
                    .ui
                    .interaction
                    .notes
                    .create("# 新便签\n- 双击切换到纯文本编辑", spawn_pos);
                bw.status_message = Some(format!("已新建便签 {note}"));
            }
            RadialAction::ToggleClickThrough => {
                Self::toggle_click_through(bw);
            }
            RadialAction::ExportCube => {
                bw.ui.color.status = Some("先拟合仿色 LUT，再在浮层点击「导出 .cube」".to_string());
                bw.status_message = Some("导出 .cube 需要先生成仿色 LUT".to_string());
            }
        }
    }

    /// 无模式裁切（按住 `C` 拖拽）：直接更新 `BoardItem` 裁切 UV，`Esc` 无损还原。
    pub fn update_crop(&mut self, bw: &mut BoardWindow, crop_held: bool, primary_down: bool) {
        let (pressed, released, escape, pointer) = bw.ui.context().input(|input| {
            (
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                input.key_pressed(egui::Key::Escape),
                input.pointer.latest_pos().map(|pos| [pos.x, pos.y]),
            )
        });
        if escape && bw.ui.interaction.crop.is_active() {
            if let Some((item, original)) = bw.ui.interaction.crop.cancel() {
                bw.board.set_crop_uv(item, original);
                bw.status_message = Some("已还原裁切（无损）".to_string());
            }
            return;
        }
        if crop_held
            && pressed
            && let Some(pointer) = pointer
        {
            let world = bw.camera.screen_to_world(pointer);
            let targets = bw.board.hit_targets();
            if let Some(item) = refcanvas_ui::hit_test(&targets, world)
                && let Some(state) = bw.board.item(item).cloned()
            {
                if state.locked {
                    bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
                    return;
                }
                bw.board.select(Some(item));
                bw.ui.interaction.crop.begin(item, state.crop_uv);
                bw.crop_anchor = world_to_item_uv(bw, item, world).unwrap_or([0.0, 0.0]);
                bw.status_message = Some("裁切中：拖拽框选保留区域，Esc 还原".to_string());
            }
            return;
        }
        if !bw.ui.interaction.crop.is_active() {
            return;
        }
        let (Some(pointer), Some(item)) = (pointer, bw.ui.interaction.crop.item()) else {
            return;
        };
        if primary_down {
            let world = bw.camera.screen_to_world(pointer);
            if let Some(uv) = world_to_item_uv(bw, item, world) {
                let anchor = bw.crop_anchor;
                bw.ui.interaction.crop.update(anchor, uv);
                bw.board.set_crop_uv(item, bw.ui.interaction.crop.current());
            }
        }
        if released {
            if let Some((item, uv)) = bw.ui.interaction.crop.commit() {
                bw.board.set_crop_uv(item, uv);
                bw.status_message = Some("裁切已提交（源文件未改动）".to_string());
            }
        }
    }

    /// 像素吸色放大镜（按住 `S`）：从条目的 CPU 像素缓存采样并写入渲染快照。
    pub fn update_magnifier(&mut self, bw: &mut BoardWindow, picker_held: bool) {
        if !picker_held {
            bw.ui.interaction.magnifier = None;
            bw.pixel_picker = None;
            return;
        }
        let pointer = bw
            .ui
            .context()
            .input(|input| input.pointer.latest_pos().map(|pos| [pos.x, pos.y]));
        let Some(pointer) = pointer else {
            bw.ui.interaction.magnifier = None;
            bw.pixel_picker = None;
            return;
        };
        let world = bw.camera.screen_to_world(pointer);
        let targets = bw.board.hit_targets();
        let view = refcanvas_ui::hit_test(&targets, world).and_then(|item| {
            let state = bw.board.item(item)?;
            let cache = bw.pixel_cache.as_ref()?;
            if cache.asset != state.asset {
                return None;
            }
            let uv = world_to_item_uv(bw, item, world)?;
            let pixel = [
                (uv[0] * cache.width as f32).floor() as i64,
                (uv[1] * cache.height as f32).floor() as i64,
            ];
            build_view(
                &cache.pixels,
                [cache.width, cache.height],
                pixel,
                MAGNIFIER_RADIUS,
                pointer,
                world,
            )
        });
        bw.pixel_picker = view.as_ref().map(to_picker_sample);
        bw.ui.interaction.magnifier = view;
    }

    /// 条目拖动 + Figma 磁吸（主键按住条目拖动时替代画布平移）。
    pub fn update_item_drag(&mut self, bw: &mut BoardWindow, input: &CanvasInput) {
        let Some(drag) = bw.item_drag else {
            return;
        };
        let Some(pointer) = input.pointer else {
            return;
        };
        if input.drag_delta == [0.0, 0.0] {
            return;
        }
        let world = bw.camera.screen_to_world(pointer);
        let raw = [world[0] - drag.grab_world[0], world[1] - drag.grab_world[1]];
        let Some(state) = bw.board.item(drag.item).cloned() else {
            return;
        };
        let size = bw.board.item_world_size(&state);
        let rect = SnapRect::from_center_size(drag.start_position, size);
        let others = bw.board.snap_candidates(Some(drag.item));
        let zoom = bw.camera.zoom().max(0.01);
        let config = SnapConfig {
            threshold_world: SNAP_THRESHOLD_PX / zoom,
            spacing_tolerance: 2.0 / zoom,
        };
        let outcome = snap_move(rect, &others, raw, config);
        let target_pos = [
            drag.start_position[0] + outcome.offset[0],
            drag.start_position[1] + outcome.offset[1],
        ];
        if bw.board.selected_count() > 1 {
            let delta = [
                target_pos[0] - state.position[0],
                target_pos[1] - state.position[1],
            ];
            bw.board.move_selected_by(delta);
        } else {
            bw.board.set_position(drag.item, target_pos);
        }
        bw.snap_guides = outcome
            .guides
            .into_iter()
            .chain(outcome.spacing_guides)
            .collect::<Vec<SnapGuide>>();
        if let Some(state) = bw.item_drag.as_mut() {
            state.moved = true;
        }
    }

    /// 开始一次条目拖动（主键点击命中条目时调用；锁定条目拒绝拖动并温和提示）。
    pub fn begin_item_drag(bw: &mut BoardWindow, item: BoardItemId, world: [f32; 2]) {
        if bw.board.item(item).is_some_and(|state| state.locked) {
            bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
            return;
        }
        let start_position = bw
            .board
            .item(item)
            .map(|state| state.position)
            .unwrap_or(world);
        bw.item_drag = Some(ItemDrag {
            item,
            grab_world: world,
            start_position,
            moved: false,
        });
    }

    /// 结束条目拖动并清空磁吸辅助线。
    pub fn end_item_drag(bw: &mut BoardWindow) {
        if bw.item_drag.take().is_some() {
            bw.snap_guides.clear();
        }
    }
}

/// 世界坐标 → 条目本地 UV（按未旋转 AABB 映射；裁切框选与吸色采样共用）。
fn world_to_item_uv(bw: &BoardWindow, item: BoardItemId, world: [f32; 2]) -> Option<[f32; 2]> {
    let state = bw.board.item(item)?;
    let size = bw.board.item_world_size(state);
    if size[0].abs() < 1.0e-3 || size[1].abs() < 1.0e-3 {
        return None;
    }
    let u = (world[0] - state.position[0]) / size[0] + 0.5;
    let v = (world[1] - state.position[1]) / size[1] + 0.5;
    Some([u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)])
}

/// 通过 winit 原生安全接口应用鼠标穿透与置顶状态，避免在 `WS_EX_NOREDIRECTIONBITMAP` 窗口上
/// 强行写入 `WS_EX_LAYERED` / `SetLayeredWindowAttributes` 导致 Win10 Vulkan 交换链丢失闪退。
pub(crate) fn apply_window_chrome(bw: &BoardWindow) -> Result<(), String> {
    bw.window
        .set_cursor_hittest(!bw.chrome.effective_click_through())
        .map_err(|err| err.to_string())?;
    let level = if bw.chrome.is_click_through() || bw.chrome.is_topmost() {
        winit::window::WindowLevel::AlwaysOnTop
    } else {
        winit::window::WindowLevel::Normal
    };
    bw.window.set_window_level(level);
    Ok(())
}

/// 判断全局鼠标是否位于窗口顶部 44px 标题栏安全区（穿透开启时始终保留标题栏可点击，随时可关闭或取消穿透）。
pub(crate) fn is_cursor_in_top_bar(window: &winit::window::Window) -> bool {
    let Some([cx, cy]) = refcanvas_win::window::global_cursor_pos() else {
        return false;
    };
    let Ok(pos) = window.outer_position() else {
        return false;
    };
    let size = window.outer_size();
    let bar_h = (46.0 * window.scale_factor()).round() as i32;
    cx >= pos.x && cx <= pos.x + size.width as i32 && cy >= pos.y && cy <= pos.y + bar_h
}
