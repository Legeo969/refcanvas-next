//! 44px Apple-HIG 统一无边框顶栏（macOS Unified Toolbar）。
//!
//! - 左侧：极简品牌徽标 `R` + 侧边栏折叠开关（对齐 macOS Finder / Photos）
//! - 居中：**Apple Segmented Control** 分段胶囊（`浏览` | `参考板` | `仿色`）+ 左右可拖拽空白区
//! - 右侧：克制单色矢量工具按钮（粘贴截图、透明穿透、新建窗口）+ 自定义窗口控制（最小化 / 最大化 / 关闭）

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Rect, Sense, Stroke, pos2, vec2,
};
use refcanvas_core::CameraDampingMode;

use crate::icons::{Icon, icon_button, icon_button_sized, paint_icon};
use crate::theme;

/// 应用三大工作区模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceMode {
    /// 全工作区资产浏览器（类似 Finder + Photos）。
    Browse,
    /// 无限参考板画布（默认）。
    #[default]
    Board,
    /// 参考图仿色与 HDR 监视器。
    ColorMatch,
}

/// 顶部状态栏 + 底部状态栏共享的只读视图数据。
#[derive(Debug, Clone, PartialEq)]
pub struct StatusBarState {
    /// 当前工作区模式。
    pub mode: WorkspaceMode,
    /// 当前激活的参考板名称。
    pub board_name: String,
    /// 当前相机缩放倍率（`1.0` = 100%）。
    pub zoom: f32,
    /// 当前活跃的缩放阻尼模式。
    pub damping_mode: CameraDampingMode,
    /// 估算瞬时 FPS。
    pub fps: f32,
    /// 纹理缓存已用显存字节数。
    pub vram_used_bytes: u64,
    /// 显存预算上限字节数。
    pub vram_budget_bytes: u64,
    /// 当前渲染后端标识（如 `DX12`）。
    pub backend: String,
    /// 当前画布上的资产条数。
    pub item_count: usize,
    /// 左侧导航栏是否展开。
    pub sidebar_open: bool,
    /// 资产抽屉是否展开（参考板模式 Tab 快捷抽屉）。
    pub drawer_open: bool,
    /// 仿色与 HDR 面板是否展开。
    pub color_open: bool,
    /// 透明穿透悬浮态是否开启。
    pub click_through: bool,
    /// 窗口当前是否最大化。
    pub maximized: bool,
    /// 当前表面是否为 HDR 输出。
    pub hdr_output: bool,
    /// 当前是否开启画布灰度测明度模式。
    pub grayscale: bool,
    /// 当前画布选中的参考图数量。
    pub selected_count: usize,
    /// 当前选中项是否处于锁定状态。
    pub selected_locked: bool,
    /// 当前选中项的不透明度（`0.1..=1.0`）。
    pub selected_opacity: f32,
    /// 设置中心弹窗当前是否打开。
    pub settings_open: bool,
    /// 底部状态栏临时提示。
    pub status_message: Option<String>,
}

impl Default for StatusBarState {
    fn default() -> Self {
        Self {
            mode: WorkspaceMode::Board,
            board_name: "参考板 01".to_string(),
            zoom: 1.0,
            damping_mode: CameraDampingMode::SpringSmooth,
            fps: 0.0,
            vram_used_bytes: 0,
            vram_budget_bytes: 512 * 1024 * 1024,
            backend: "DX12".to_string(),
            item_count: 0,
            sidebar_open: true,
            drawer_open: false,
            color_open: false,
            click_through: false,
            maximized: false,
            hdr_output: false,
            grayscale: false,
            selected_count: 0,
            selected_locked: false,
            selected_opacity: 1.0,
            settings_open: false,
            status_message: None,
        }
    }
}

/// 顶部统一工具栏返回的用户点击动作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TopBarActions {
    /// 切换到目标工作区模式。
    pub switch_mode: Option<WorkspaceMode>,
    /// 切换左侧导航栏显示/隐藏。
    pub toggle_sidebar: bool,
    /// 切换资产抽屉（`Tab`）。
    pub toggle_drawer: bool,
    /// 切换仿色面板（`M`）。
    pub toggle_color: bool,
    /// 切换透明穿透悬浮态。
    pub toggle_click_through: bool,
    /// 从剪贴板粘贴截图。
    pub paste_clipboard: bool,
    /// 新建独立窗口（`Ctrl+N`）。
    pub new_window: bool,
    /// 打开 / 关闭设置中心（`Ctrl+,`）。
    pub toggle_settings: bool,
    /// 切换阻尼模式。
    pub toggle_damping: bool,
    /// 开始拖拽无边框窗口。
    pub start_window_drag: bool,
    /// 双击标题栏空白区切换最大化。
    pub toggle_maximize: bool,
    /// 最小化窗口。
    pub minimize_window: bool,
    /// 关闭当前窗口。
    pub close_window: bool,
}

/// 阻尼模式的中文展示标签。
pub fn damping_label(mode: CameraDampingMode) -> &'static str {
    match mode {
        CameraDampingMode::SpringSmooth => "弹簧丝滑",
        CameraDampingMode::InstantZeroDamping => "零阻尼瞬时",
    }
}

/// 将字节数格式化为紧凑的 MB 文案。
pub fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("{mb:.1} MB")
}

/// 绘制 44px Apple 风格统一无边框顶栏。
pub fn show_top_bar(ui: &mut egui::Ui, state: &StatusBarState) -> TopBarActions {
    let mut actions = TopBarActions::default();

    let frame = egui::Frame::NONE
        .fill(theme::BG_TITLEBAR)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::symmetric(12, 7));

    let panel_resp = egui::Panel::top("refcanvas-status-bar")
        .exact_size(44.0)
        .frame(frame)
        .show(ui, |ui| {
            let full_rect = ui.max_rect();

            // 预测量右侧「粘贴截图」胶囊真实宽度，确保居中分段控制器精准居正中且绝不重叠。
            let paste_w = measure_paste_pill_width(ui);
            // segmented control: 3 * 84 + 2 * 2 + 3 * 2 = 262
            let seg_outer_w = 262.0_f32;
            // 右侧: paste + 4 + pin(28) + 4 + plus(28) + 4 + settings(28) + 4 + div(7) + 4 + win*3(90) + 4*2(8)
            let right_controls_w =
                paste_w + 4.0 + 28.0 + 4.0 + 28.0 + 4.0 + 28.0 + 4.0 + 7.0 + 4.0 + 98.0;

            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                // ── 左侧：精致 Squircle 品牌徽标 + 侧边栏折叠按钮 ──
                let (badge_rect, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                theme::paint_glass_card(
                    ui.painter(),
                    badge_rect,
                    7,
                    theme::EMERALD,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 42),
                );
                // 强化顶部 1px 微高光质感
                ui.painter().line_segment(
                    [
                        pos2(badge_rect.left() + 6.0, badge_rect.top() + 1.0),
                        pos2(badge_rect.right() - 6.0, badge_rect.top() + 1.0),
                    ],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 88)),
                );
                ui.painter().text(
                    badge_rect.center(),
                    Align2::CENTER_CENTER,
                    "R",
                    FontId::proportional(13.5),
                    Color32::from_rgb(8, 22, 15),
                );
                ui.label(
                    egui::RichText::new("RefCanvas")
                        .size(13.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(2.0);
                if icon_button(
                    ui,
                    Icon::SidebarToggle,
                    state.sidebar_open,
                    false,
                    "切换左侧导航栏",
                )
                .clicked()
                {
                    actions.toggle_sidebar = true;
                }

                // 左侧动态拖拽空白区（将分段控制器推到窗口正中）
                let left_end = ui.cursor().left();
                let max_seg_left =
                    (full_rect.right() - right_controls_w - seg_outer_w - 16.0).max(left_end + 8.0);
                let desired_seg_left =
                    (full_rect.center().x - seg_outer_w * 0.5).clamp(left_end + 8.0, max_seg_left);
                let left_drag_w = (desired_seg_left - left_end - 8.0).max(4.0);
                handle_drag_strip(ui, left_drag_w, &mut actions);

                // ── 居中：Apple Segmented Control 分段胶囊 ──
                show_segmented_modes(ui, state.mode, &mut actions);

                // 右侧动态拖拽空白区
                let right_drag_w = (ui.available_width() - right_controls_w - 16.0).max(4.0);
                handle_drag_strip(ui, right_drag_w, &mut actions);

                // ── 右侧：工具动作 + 窗口控制 ──
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    if icon_button_sized(
                        ui,
                        Icon::WinClose,
                        vec2(30.0, 26.0),
                        11.5,
                        false,
                        true,
                        "关闭窗口",
                    )
                    .clicked()
                    {
                        actions.close_window = true;
                    }
                    if icon_button_sized(
                        ui,
                        Icon::WinMax,
                        vec2(30.0, 26.0),
                        11.0,
                        false,
                        false,
                        if state.maximized {
                            "还原窗口"
                        } else {
                            "最大化"
                        },
                    )
                    .clicked()
                    {
                        actions.toggle_maximize = true;
                    }
                    if icon_button_sized(
                        ui,
                        Icon::WinMin,
                        vec2(30.0, 26.0),
                        11.5,
                        false,
                        false,
                        "最小化",
                    )
                    .clicked()
                    {
                        actions.minimize_window = true;
                    }

                    theme::v_divider(ui, 16.0);

                    if icon_button(
                        ui,
                        Icon::Settings,
                        state.settings_open,
                        false,
                        "设置（Ctrl+,）",
                    )
                    .clicked()
                    {
                        actions.toggle_settings = true;
                    }
                    if icon_button(ui, Icon::Plus, false, false, "新建独立窗口（Ctrl+N）").clicked()
                    {
                        actions.new_window = true;
                    }
                    if icon_button(
                        ui,
                        Icon::Pin,
                        state.click_through,
                        false,
                        "透明穿透悬浮（按住 Alt 临时接管）",
                    )
                    .clicked()
                    {
                        actions.toggle_click_through = true;
                    }
                    if paste_pill_button(ui, paste_w).clicked() {
                        actions.paste_clipboard = true;
                    }
                });
            });
        });

    theme::paint_panel_edge(
        ui.painter(),
        panel_resp.response.rect,
        theme::PanelEdge::Bottom,
    );

    actions
}

fn handle_drag_strip(ui: &mut egui::Ui, width: f32, actions: &mut TopBarActions) {
    let (_rect, resp) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click_and_drag());
    if resp.double_clicked() {
        actions.toggle_maximize = true;
    } else if resp.drag_started() {
        actions.start_window_drag = true;
    }
}

/// 真·居中 Apple 风格分段控制器（`浏览` | `参考板` | `仿色`）。
fn show_segmented_modes(ui: &mut egui::Ui, current: WorkspaceMode, actions: &mut TopBarActions) {
    egui::Frame::NONE
        .fill(theme::BG_TRACK)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (mode, icon, label) in [
                    (WorkspaceMode::Browse, Icon::Browse, "浏览"),
                    (WorkspaceMode::Board, Icon::Board, "参考板"),
                    (WorkspaceMode::ColorMatch, Icon::ColorMatch, "仿色"),
                ] {
                    let active = current == mode;
                    let (rect, resp) = ui.allocate_exact_size(vec2(84.0, 24.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    let hovered = resp.hovered();
                    if active {
                        theme::paint_glass_card(
                            ui.painter(),
                            rect,
                            7,
                            theme::BG_ELEVATED,
                            theme::BORDER_STRONG,
                        );
                    } else if hovered {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(7),
                            Color32::from_rgba_unmultiplied_const(255, 255, 255, 10),
                        );
                    }
                    let text_fg = if active || hovered {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let icon_fg = if active {
                        theme::EMERALD_TEXT
                    } else if hovered {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let font = FontId::proportional(12.0);
                    let galley = ui
                        .painter()
                        .layout_no_wrap(label.to_string(), font, text_fg);
                    let icon_size = 12.5_f32;
                    let gap = 5.0_f32;
                    let content_w = icon_size + gap + galley.size().x;
                    let start_x = rect.center().x - content_w * 0.5;
                    let icon_rect = Rect::from_center_size(
                        pos2(start_x + icon_size * 0.5, rect.center().y),
                        vec2(icon_size, icon_size),
                    );
                    paint_icon(ui.painter(), icon_rect, icon, icon_fg);
                    let text_pos = pos2(
                        start_x + icon_size + gap,
                        rect.center().y - galley.size().y * 0.5,
                    );
                    ui.painter().galley(text_pos, galley, text_fg);
                    if resp.clicked() && !active {
                        actions.switch_mode = Some(mode);
                    }
                }
            });
        });
}

fn measure_paste_pill_width(ui: &egui::Ui) -> f32 {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap("粘贴截图".to_string(), font, theme::TEXT_SECONDARY);
    (10.0 + 13.0 + 5.0 + galley.size().x + 10.0).max(86.0)
}

fn paste_pill_button(ui: &mut egui::Ui, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered {
        theme::BG_HOVER
    } else {
        theme::BG_ELEVATED
    };
    let stroke = if hovered {
        theme::BORDER_HIGHLIGHT
    } else {
        theme::BORDER_STRONG
    };
    theme::paint_glass_card(ui.painter(), rect, 7, fill, stroke);
    let fg = if hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap("粘贴截图".to_string(), font, fg);
    let icon_size = 13.0_f32;
    let gap = 5.0_f32;
    let content_w = icon_size + gap + galley.size().x;
    let start_x = rect.center().x - content_w * 0.5;
    let icon_rect = Rect::from_center_size(
        pos2(start_x + icon_size * 0.5, rect.center().y),
        vec2(icon_size, icon_size),
    );
    paint_icon(ui.painter(), icon_rect, Icon::Camera, fg);
    let text_pos = pos2(
        start_x + icon_size + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, fg);
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("从剪贴板粘贴图片到参考板（Ctrl+V）")
}
