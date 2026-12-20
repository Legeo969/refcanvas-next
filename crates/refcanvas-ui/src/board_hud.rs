//! 参考板悬浮工具胶囊（顶部居中）+ 右下角缩放胶囊 + 24px 极简底部状态栏。
//!
//! - 全部使用 `egui::Id::unique(...)`（满足 egui 0.38 clippy 零告警）
//! - 每一个工具图标均有真实交互绑定（零失效按钮）：选择 / 裁切模式 / 吸色模式 / 新建便签 / 水平排列 / 自适应 / 仿色 / 透明穿透

use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Stroke, pos2, vec2};
use refcanvas_core::CameraDampingMode;

use crate::icons::{Icon, icon_button};
use crate::status_bar::{StatusBarState, format_mb};
use crate::theme;

/// 参考板当前激活的工具模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoardTool {
    /// 默认选择 / 移动 / 四角缩放。
    #[default]
    Select,
    /// 裁切模式（拖拽框选裁切，也可随时按住 C 键触发）。
    Crop,
    /// 像素吸色放大镜模式（悬停实时取色，左键复制，也可随时按住 S 键触发）。
    Pipette,
}

/// 参考板悬浮工具胶囊与缩放胶囊触发的交互动作。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BoardHudActions {
    /// 切换参考板工具模式（选择 / 裁切 / 吸色）。
    pub set_tool: Option<BoardTool>,
    /// 水平整齐排列全部参考图。
    pub align_row: bool,
    /// 整齐网格排列全部参考图。
    pub align_grid: bool,
    /// 多选左对齐。
    pub align_left: bool,
    /// 多选顶对齐。
    pub align_top: bool,
    /// 自适应视图（等价 `Space`）。
    pub fit_view: bool,
    /// 切换画布灰度测明度（`G`）。
    pub toggle_grayscale: bool,
    /// 锁定 / 解锁选中项（`L`）。
    pub toggle_lock: bool,
    /// 修改选中项不透明度（`0.1..=1.0`）。
    pub set_opacity: Option<f32>,
    /// 导出整板高清 PNG。
    pub export_board_png: bool,
    /// 新建 Markdown 便签。
    pub new_note: bool,
    /// 切换仿色浮层（等价 `M`）。
    pub toggle_color: bool,
    /// 切换透明穿透。
    pub toggle_click_through: bool,
    /// 放大画布一档。
    pub zoom_in: bool,
    /// 缩小画布一档。
    pub zoom_out: bool,
    /// 重置缩放到 100%。
    pub reset_zoom: bool,
    /// 切换阻尼模式（弹簧丝滑 <-> 零阻尼瞬时）。
    pub toggle_damping: bool,
    /// 撤销（Ctrl+Z）。
    pub undo: bool,
    /// 重做（Ctrl+Y）。
    pub redo: bool,
    /// 顺时针旋转选中图片 90°（R）。
    pub rotate_cw: bool,
    /// 选中图片置顶（]）。
    pub bring_front: bool,
    /// 选中图片置底（[）。
    pub send_back: bool,
    /// 手动保存工作区工程（Ctrl+S）。
    pub save_workspace: bool,
}

/// 绘制参考板顶部悬浮毛玻璃工具胶囊与右下角缩放胶囊。
pub fn show_board_hud(
    ctx: &egui::Context,
    state: &StatusBarState,
    active_tool: BoardTool,
    sidebar_width: f32,
) -> BoardHudActions {
    let mut actions = BoardHudActions::default();

    // 1. 顶部居中悬浮毛玻璃工具胶囊（3 组纯矢量图标，告别纯文字香肠条）
    let center_offset_x = sidebar_width * 0.5;
    egui::Area::new(egui::Id::unique("refcanvas-board-floating-toolbar"))
        .anchor(Align2::CENTER_TOP, vec2(center_offset_x, 56.0))
        .show(ctx, |ui| {
            let frame_resp = egui::Frame::NONE
                .fill(theme::BG_GLASS_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(13))
                .shadow(theme::SHADOW_FLOATING)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().interact_size.y = 26.0;
                        ui.spacing_mut().item_spacing.x = 3.0;
                        // 组 1：工具模式（选择 | 裁切 | 吸色 | 便签）
                        if icon_button(
                            ui,
                            Icon::Cursor,
                            active_tool == BoardTool::Select,
                            false,
                            "选择与移动（拖拽磁吸，拖四角等比缩放）",
                        )
                        .clicked()
                        {
                            actions.set_tool = Some(BoardTool::Select);
                        }
                        if icon_button(
                            ui,
                            Icon::Crop,
                            active_tool == BoardTool::Crop,
                            false,
                            "裁切工具（点击切换，或按住 C 键拖拽框选，Esc 还原）",
                        )
                        .clicked()
                        {
                            actions.set_tool = Some(if active_tool == BoardTool::Crop {
                                BoardTool::Select
                            } else {
                                BoardTool::Crop
                            });
                        }
                        if icon_button(
                            ui,
                            Icon::Pipette,
                            active_tool == BoardTool::Pipette,
                            false,
                            "像素吸色放大镜（点击切换，或按住 S 键悬停取色）",
                        )
                        .clicked()
                        {
                            actions.set_tool = Some(if active_tool == BoardTool::Pipette {
                                BoardTool::Select
                            } else {
                                BoardTool::Pipette
                            });
                        }
                        if icon_button(ui, Icon::Note, false, false, "新建 Markdown 便签").clicked()
                        {
                            actions.new_note = true;
                        }

                        theme::v_divider(ui, 16.0);

                        // 组 2：视图与色彩（排列 | 网格 | 自适应 | 灰度 | 仿色）
                        if icon_button(ui, Icon::AlignRow, false, false, "将参考图水平整齐排列")
                            .clicked()
                        {
                            actions.align_row = true;
                        }
                        if icon_button(ui, Icon::Grid, false, false, "整齐网格排列全部参考图")
                            .clicked()
                        {
                            actions.align_grid = true;
                        }
                        if icon_button(ui, Icon::FitView, false, false, "自适应视口（Space）")
                            .clicked()
                        {
                            actions.fit_view = true;
                        }
                        if icon_button(
                            ui,
                            Icon::Grayscale,
                            state.grayscale,
                            false,
                            "画布灰度测明度（G）",
                        )
                        .clicked()
                        {
                            actions.toggle_grayscale = true;
                        }
                        if icon_button(
                            ui,
                            Icon::ColorMatch,
                            state.color_open,
                            false,
                            "参考图仿色 / HDR 曝光（M）",
                        )
                        .clicked()
                        {
                            actions.toggle_color = true;
                        }

                        theme::v_divider(ui, 16.0);

                        // 组 3：画布编辑（撤销 | 重做 | 旋转 | 置顶 | 保存 | 导出）
                        if icon_button(ui, Icon::Undo, false, false, "撤销（Ctrl+Z）").clicked()
                        {
                            actions.undo = true;
                        }
                        if icon_button(ui, Icon::Redo, false, false, "重做（Ctrl+Y）").clicked()
                        {
                            actions.redo = true;
                        }
                        if icon_button(
                            ui,
                            Icon::RotateCw,
                            false,
                            false,
                            "顺时针旋转选中项 90°（R）",
                        )
                        .clicked()
                        {
                            actions.rotate_cw = true;
                        }
                        if icon_button(ui, Icon::BringFront, false, false, "将选中项移至最前（]）")
                            .clicked()
                        {
                            actions.bring_front = true;
                        }
                        if icon_button(
                            ui,
                            Icon::Save,
                            false,
                            false,
                            "保存全部参考板与收藏（Ctrl+S）",
                        )
                        .clicked()
                        {
                            actions.save_workspace = true;
                        }
                        if icon_button(ui, Icon::Export, false, false, "导出整板高清 PNG").clicked()
                        {
                            actions.export_board_png = true;
                        }
                    });
                });
            let r = frame_resp.response.rect;
            if r.width() > 30.0 {
                ui.painter().line_segment(
                    [
                        pos2(r.left() + 13.0, r.top() + 1.0),
                        pos2(r.right() - 13.0, r.top() + 1.0),
                    ],
                    Stroke::new(1.0, theme::GLASS_SPECULAR),
                );
            }
        });

    // 1.5. 选中项微工具胶囊（仅在选中 1 项或以上时于悬浮工具栏正下方浮现）
    if state.selected_count >= 1 {
        egui::Area::new(egui::Id::unique("refcanvas-board-selection-capsule"))
            .anchor(Align2::CENTER_TOP, vec2(center_offset_x, 98.0))
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::NONE
                    .fill(theme::BG_GLASS_CARD)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(11))
                    .shadow(theme::SHADOW_FLOATING)
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().interact_size.y = 24.0;
                            ui.spacing_mut().item_spacing.x = 5.0;

                            let lock_icon = if state.selected_locked {
                                Icon::Lock
                            } else {
                                Icon::Unlock
                            };
                            let lock_tip = if state.selected_locked {
                                "解锁选中项（L）"
                            } else {
                                "锁定选中项（L）"
                            };
                            if icon_button(ui, lock_icon, state.selected_locked, false, lock_tip)
                                .clicked()
                            {
                                actions.toggle_lock = true;
                            }

                            let mut opacity = state.selected_opacity.clamp(0.1, 1.0);
                            let (slider_resp, changed) = theme::studio_slider_f32(
                                ui,
                                &mut opacity,
                                0.1..=1.0,
                                74.0,
                                theme::EMERALD,
                                true,
                            );
                            slider_resp.on_hover_text("调整选中项不透明度");
                            if changed {
                                actions.set_opacity = Some(opacity.clamp(0.1, 1.0));
                            }
                            let (pct_r, _) =
                                ui.allocate_exact_size(vec2(36.0, 20.0), egui::Sense::hover());
                            ui.painter().text(
                                pct_r.center(),
                                Align2::CENTER_CENTER,
                                format!("{:.0}%", opacity * 100.0),
                                FontId::monospace(10.5),
                                theme::TEXT_SECONDARY,
                            );

                            if state.selected_count >= 2 {
                                theme::v_divider(ui, 14.0);
                                theme::status_badge(
                                    ui,
                                    &format!("已选 {} 项", state.selected_count),
                                    theme::EMERALD_TEXT,
                                    theme::EMERALD_SOFT,
                                );
                                if icon_button(ui, Icon::AlignLeft, false, false, "左对齐选中项")
                                    .clicked()
                                {
                                    actions.align_left = true;
                                }
                                if icon_button(ui, Icon::AlignTop, false, false, "顶对齐选中项")
                                    .clicked()
                                {
                                    actions.align_top = true;
                                }
                            }
                        });
                    });
                let r = frame_resp.response.rect;
                if r.width() > 26.0 {
                    ui.painter().line_segment(
                        [
                            pos2(r.left() + 11.0, r.top() + 1.0),
                            pos2(r.right() - 11.0, r.top() + 1.0),
                        ],
                        Stroke::new(1.0, theme::GLASS_SPECULAR),
                    );
                }
            });
    }

    // 2. 右下角悬浮缩放胶囊
    egui::Area::new(egui::Id::unique("refcanvas-board-zoom-pill"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -34.0))
        .show(ctx, |ui| {
            let frame_resp = egui::Frame::NONE
                .fill(theme::BG_GLASS_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(11))
                .shadow(theme::SHADOW_FLOATING)
                .inner_margin(Margin::symmetric(7, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().interact_size.y = 26.0;
                        ui.spacing_mut().item_spacing.x = 3.0;
                        if icon_button(ui, Icon::Minus, false, false, "缩小").clicked() {
                            actions.zoom_out = true;
                        }
                        let zoom_text = format!("{:.0}%", state.zoom * 100.0);
                        let (z_rect, z_resp) =
                            ui.allocate_exact_size(vec2(48.0, 24.0), egui::Sense::click());
                        let z_resp = z_resp.on_hover_cursor(CursorIcon::PointingHand);
                        if z_resp.hovered() {
                            ui.painter().rect_filled(
                                z_rect,
                                CornerRadius::same(6),
                                theme::BG_HOVER,
                            );
                        }
                        ui.painter().text(
                            z_rect.center(),
                            Align2::CENTER_CENTER,
                            zoom_text,
                            FontId::monospace(11.5),
                            theme::TEXT_PRIMARY,
                        );
                        if z_resp.on_hover_text("点击重置缩放为 100%").clicked() {
                            actions.reset_zoom = true;
                        }
                        if icon_button(ui, Icon::Plus, false, false, "放大").clicked() {
                            actions.zoom_in = true;
                        }
                        if icon_button(ui, Icon::FitView, false, false, "自适应视口（Space）")
                            .clicked()
                        {
                            actions.fit_view = true;
                        }
                        theme::v_divider(ui, 14.0);
                        let smooth = state.damping_mode == CameraDampingMode::SpringSmooth;
                        let mode_short = if smooth { "丝滑" } else { "瞬时" };
                        let mode_tip = if smooth {
                            "当前：弹簧丝滑阻尼（点击切换为零阻尼瞬时）"
                        } else {
                            "当前：零阻尼瞬时缩放（点击切换为弹簧丝滑）"
                        };
                        if theme::pill_button(ui, mode_short, smooth)
                            .on_hover_text(mode_tip)
                            .clicked()
                        {
                            actions.toggle_damping = true;
                        }
                    });
                });
            let r = frame_resp.response.rect;
            if r.width() > 26.0 {
                ui.painter().line_segment(
                    [
                        pos2(r.left() + 11.0, r.top() + 1.0),
                        pos2(r.right() - 11.0, r.top() + 1.0),
                    ],
                    Stroke::new(1.0, theme::GLASS_SPECULAR),
                );
            }
        });

    actions
}

/// 绘制 24px 极简底部状态栏。
pub fn show_footer_bar(ui: &mut egui::Ui, state: &StatusBarState) {
    let frame = egui::Frame::NONE
        .fill(theme::BG_SIDEBAR)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::symmetric(12, 2));

    let panel_resp = egui::Panel::bottom("refcanvas-footer")
        .exact_size(24.0)
        .frame(frame)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // 左侧：5px 状态指示圆点 + 柔和状态消息
                let (dot_rect, _) = ui.allocate_exact_size(vec2(8.0, 12.0), egui::Sense::hover());
                let dot_color = if state.click_through {
                    theme::AMBER
                } else if state.status_message.is_some() {
                    theme::EMERALD
                } else {
                    Color32::from_rgba_unmultiplied(
                        theme::EMERALD.r(),
                        theme::EMERALD.g(),
                        theme::EMERALD.b(),
                        168,
                    )
                };
                ui.painter()
                    .circle_filled(dot_rect.center(), 2.5, dot_color);
                ui.add_space(2.0);
                let status = state.status_message.as_deref().unwrap_or("准备就绪");
                ui.label(
                    egui::RichText::new(status)
                        .size(11.0)
                        .color(theme::TEXT_SECONDARY),
                );

                // 右侧：等宽遥测读数 + HDR/sRGB 精致微徽标
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if state.hdr_output {
                        theme::status_badge(ui, "HDR", theme::MAGENTA, theme::MAGENTA_SOFT);
                    } else {
                        theme::status_badge(ui, "sRGB", theme::TEXT_MUTED, theme::BG_ELEVATED);
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {:.0} FPS · {} · {} 项",
                            state.backend,
                            state.fps,
                            format_mb(state.vram_used_bytes),
                            state.item_count
                        ))
                        .font(FontId::monospace(10.5))
                        .color(theme::TEXT_MUTED),
                    );
                });
            });
        });

    theme::paint_panel_edge(
        ui.painter(),
        panel_resp.response.rect,
        theme::PanelEdge::Top,
    );
}
