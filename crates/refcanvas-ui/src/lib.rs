//! RefCanvas Next 原生 UI 层（基于 `egui 0.38` 纯 Rust 渲染，Apple-HIG 暗色设计语言）。
//!
//! 职责：
//! 1. 44px Apple 统一无边框顶栏（居中分段控制器：`浏览` | `参考板` | `仿色`）；
//! 2. 220px Apple Finder 风格左侧导航栏（收藏 / 快捷位置与真实磁盘 / 多参考板 / 回收站）；
//! 3. 全工作区 Apple Finder + Photos 混合资产浏览器（路径面包屑 / 子文件夹 / 自适应画廊 / Quick Inspector）；
//! 4. 参考板悬浮毛玻璃工具胶囊、右下角缩放胶囊、24px 极简底栏、画布高亮覆盖层与 M4 交互控制器。

#![forbid(unsafe_code)]

pub mod board_hud;
pub mod browse_view;
pub mod canvas_overlay;
pub mod color_panel;
pub mod drawer;
pub mod fonts;
pub mod icons;
pub mod interaction;
pub mod settings_modal;
pub mod sidebar;
pub mod status_bar;
pub mod theme;

pub use board_hud::{BoardHudActions, BoardTool, show_board_hud, show_footer_bar};
pub use browse_view::{
    BrowseFolder, BrowseMedia, BrowseViewAction, BrowseViewData, BrowseViewState, InspectorPreview,
    TrashedItemView,
};
pub use canvas_overlay::{CanvasOverlayData, show_canvas_overlay};
pub use color_panel::{ColorBoardCandidate, ColorPanelOutput, ColorPanelState};
pub use drawer::{
    CARD_MIN_WIDTH, DRAWER_WIDTH, DrawerAction, DrawerAsset, DrawerCard, DrawerFilter,
    DrawerOutput, DrawerState, GridLayout,
};
pub use fonts::{FontInstallReport, install_cjk_fallback};
pub use interaction::{
    CameraAction, CanvasInput, CropSession, GestureController, HitTarget, InteractionController,
    InteractionModifiers, InteractionOutput, NoteBoard, NoteCard, RadialAction, RadialMenuState,
    clamp_crop_uv, collect_modifiers, hit_test,
};
pub use settings_modal::{
    AppSettings, BridgeInfo, SettingsActions, SettingsModalState, SettingsTab,
};
pub use sidebar::{LocationEntry, SidebarAction, SidebarState};
pub use status_bar::{
    StatusBarState, TopBarActions, WorkspaceMode, damping_label, format_mb, show_top_bar,
};

use std::collections::VecDeque;
use std::time::Instant;

/// 传递给 `refcanvas-render` 的单帧 UI 渲染输出。
pub struct UiFrameOutput {
    /// 已烘焙的 egui 图元网格（交由 `egui_wgpu::Renderer` 绘制）。
    pub primitives: Vec<egui::ClippedPrimitive>,
    /// 本帧新增/释放的 egui 字体与图标纹理变更。
    pub textures_delta: egui::TexturesDelta,
    /// 本帧逻辑像素缩放比。
    pub pixels_per_point: f32,
    /// `egui_winit` 需要的平台输出（光标样式、剪贴板写入等）。
    pub platform_output: egui::PlatformOutput,
    /// 顶部统一工具栏触发的按钮动作。
    pub top_bar: TopBarActions,
    /// 左侧导航栏触发的动作。
    pub sidebar: SidebarAction,
    /// 全工作区浏览器触发的动作（仅在浏览模式或回收站视图有效）。
    pub browse: BrowseViewAction,
    /// 参考板悬浮工具胶囊与缩放胶囊触发的动作。
    pub board_hud: BoardHudActions,
    /// 左侧快捷资产抽屉本帧输出（参考板模式下按 Tab 呼出）。
    pub drawer: DrawerOutput,
    /// 右侧仿色与 HDR 面板本帧输出。
    pub color: ColorPanelOutput,
    /// M4 交互本帧输出（径向菜单 / 吸色 / 裁切 / 便签 / 穿透临时接管）。
    pub interaction: InteractionOutput,
    /// 设置中心弹窗本帧输出（偏好设置变更 / 复制 Token / 打开数据目录 / 恢复默认）。
    pub settings: SettingsActions,
    /// 供 `GestureController` 消费的画布指针/滚轮/按键快照（已避开 UI 控件焦点）。
    pub canvas_input: CanvasInput,
}

/// 顶层 UI 状态机（持有 `egui::Context` 与各工作区子状态）。
pub struct UiState {
    ctx: egui::Context,
    /// 字体安装摘要。
    pub fonts: FontInstallReport,
    /// 当前顶栏与底栏视图状态。
    pub status: StatusBarState,
    /// 左侧 Finder 风格导航栏状态。
    pub sidebar: SidebarState,
    /// 全工作区资产浏览器状态。
    pub browse: BrowseViewState,
    /// 当前参考板激活工具（选择 / 裁切 / 吸色）。
    pub active_tool: BoardTool,
    /// 参考板模式 Tab 快捷资产抽屉状态。
    pub drawer: DrawerState,
    /// 仿色与 HDR 面板状态。
    pub color: ColorPanelState,
    /// 画布选中框、磁吸参考线与空状态提示覆盖层数据。
    pub overlay: CanvasOverlayData,
    /// M4 交互控制器（径向菜单 / 吸色 / 裁切 / 便签 / 穿透）。
    pub interaction: InteractionController,
    /// Apple Pro 设置中心模态窗状态（`Ctrl+,` 或顶栏齿轮开关）。
    pub settings: SettingsModalState,
    frame_times: VecDeque<Instant>,
}

impl UiState {
    /// 构造并初始化 `egui::Context`、中文字体回退与 Apple-HIG 暗色主题。
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        let fonts = install_cjk_fallback(&ctx);
        theme::apply_studio_theme(&ctx);
        Self {
            ctx,
            fonts,
            status: StatusBarState::default(),
            sidebar: SidebarState::default(),
            browse: BrowseViewState::default(),
            active_tool: BoardTool::Select,
            drawer: DrawerState::new(),
            color: ColorPanelState::new(),
            overlay: CanvasOverlayData::default(),
            interaction: InteractionController::new(),
            settings: SettingsModalState::new(),
            frame_times: VecDeque::with_capacity(64),
        }
    }

    /// 借用底层 `egui::Context`（供 `egui_winit::State` 喂事件）。
    pub fn context(&self) -> &egui::Context {
        &self.ctx
    }

    /// 记录一次渲染时间戳并返回滑动窗口（最近 0.5 秒）内的估算 FPS。
    pub fn tick_fps(&mut self) -> f32 {
        let now = Instant::now();
        self.frame_times.push_back(now);
        while let Some(&front) = self.frame_times.front() {
            if now.duration_since(front).as_secs_f32() > 0.5 {
                self.frame_times.pop_front();
            } else {
                break;
            }
        }
        if self.frame_times.len() < 2 {
            return 0.0;
        }
        let span = now
            .duration_since(*self.frame_times.front().unwrap())
            .as_secs_f32();
        if span <= 0.0 {
            0.0
        } else {
            (self.frame_times.len() as f32 - 1.0) / span
        }
    }

    /// 运行一帧完整的 egui UI 布局与图元烘焙。
    pub fn run_frame(
        &mut self,
        raw_input: egui::RawInput,
        drawer_assets: &[DrawerAsset],
        browse_data: &BrowseViewData,
        dt: f32,
    ) -> UiFrameOutput {
        let mut top_bar = TopBarActions::default();
        let mut sidebar_action = SidebarAction::default();
        let mut browse_action = BrowseViewAction::default();
        let mut board_hud = BoardHudActions::default();
        let mut drawer_output = DrawerOutput::default();
        let mut color_output = ColorPanelOutput::default();
        let mut interaction_output = InteractionOutput::default();
        let mut settings_actions = SettingsActions::default();

        // 同步设置弹窗开启态至顶栏齿轮高亮
        self.status.settings_open = self.settings.open;

        let status = &self.status;
        let sidebar = &mut self.sidebar;
        let browse = &mut self.browse;
        let active_tool = self.active_tool;
        let drawer = &mut self.drawer;
        let color = &mut self.color;
        let overlay = &self.overlay;
        let interaction = &mut self.interaction;
        let settings = &mut self.settings;
        let mode = status.mode;
        let sidebar_width = if sidebar.open { 220.0 } else { 0.0 };

        let ctx = self.ctx.clone();
        let output = ctx.run_ui(raw_input, |ui| {
            // 全局快捷键 Ctrl+, 开关设置中心
            if ui.ctx().input(|i| {
                i.modifiers.command && !i.modifiers.alt && i.key_pressed(egui::Key::Comma)
            }) {
                settings.toggle();
            }

            // 1. 44px Apple 统一无边框顶栏
            top_bar = show_top_bar(ui, status);
            if top_bar.toggle_settings {
                settings.toggle();
            }

            // 2. 24px 极简底部状态栏
            show_footer_bar(ui, status);

            // 3. 220px Apple Finder 左侧导航栏
            sidebar_action = sidebar.show(ui, mode == WorkspaceMode::Browse);

            // 4. 按工作区模式分发主区域
            if mode == WorkspaceMode::Browse || browse_data.viewing_trash {
                browse_action = browse.show(ui, browse_data);
            } else {
                // 参考板 / 仿色模式：支持 Tab 快捷抽屉、悬浮工具胶囊、缩放胶囊、选中框与 M4 交互
                drawer_output = drawer.show(ui, drawer_assets, dt);
                board_hud = show_board_hud(ui.ctx(), status, active_tool, sidebar_width);
                show_canvas_overlay(ui, overlay);
                color_output = color.show(ui);
                let mut mods = interaction::collect_modifiers(ui.ctx());
                if active_tool == BoardTool::Crop {
                    mods.crop_held = true;
                }
                if active_tool == BoardTool::Pipette {
                    mods.picker_held = true;
                }
                interaction_output = interaction.show(ui, mods);
            }

            // 5. 顶层设置中心磨砂玻璃模态窗
            settings_actions = settings.show(ui.ctx());
        });

        self.status.settings_open = self.settings.open;

        let canvas_input =
            if mode == WorkspaceMode::Browse || browse_data.viewing_trash || self.settings.open {
                CanvasInput::default()
            } else {
                GestureController::collect_input(&self.ctx)
            };
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);

        UiFrameOutput {
            primitives,
            textures_delta: output.textures_delta,
            pixels_per_point: output.pixels_per_point,
            platform_output: output.platform_output,
            top_bar,
            sidebar: sidebar_action,
            browse: browse_action,
            board_hud,
            drawer: drawer_output,
            color: color_output,
            interaction: interaction_output,
            settings: settings_actions,
            canvas_input,
        }
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_state_runs_headless_frame_without_panicking() {
        let mut state = UiState::new();
        state.status.zoom = 1.5;
        state.status.fps = 120.0;
        let browse_data = BrowseViewData::default();
        let mut output = state.run_frame(egui::RawInput::default(), &[], &browse_data, 0.016);
        assert!(!output.top_bar.toggle_damping);
        assert!(output.pixels_per_point > 0.0);
        output.textures_delta.clear();
    }
}
