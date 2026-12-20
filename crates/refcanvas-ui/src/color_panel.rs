//! 仿色对比浮层（M3-T3 曝光控制 / M3-T5 `M` 键原地仿色分屏）。
//!
//! 浮层提供：曝光 EV、Gamma、色调映射模式（Linear / ACES / Reinhard）、仿色强度、
//! 分屏杆（左原图 / 右 LUT）与一键导出 `.cube`。所有数值实时回传给渲染层，
//! 拖动滑块不触发任何重算（LUT 已常驻 GPU）。

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Rect, Sense, Stroke, pos2, vec2,
};
use refcanvas_color::{ExposureSettings, ToneMapMode};

use crate::icons::{Icon, icon_button_sized, paint_icon};
use crate::theme;

/// 曝光滑块范围（EV）。
pub const EV_RANGE: std::ops::RangeInclusive<f32> = -8.0..=8.0;
/// Gamma 滑块范围。
pub const GAMMA_RANGE: std::ops::RangeInclusive<f32> = 0.5..=3.0;

/// 参考板上可供仿色选择的图片条目摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorBoardCandidate {
    /// 白板条目标识（`BoardItemId.0`）。
    pub id: u64,
    /// 文件名展示标签。
    pub name: String,
}

/// 仿色浮层状态（渲染线程独占，不使用全局共享状态）。
#[derive(Debug, Clone, PartialEq)]
pub struct ColorPanelState {
    /// 浮层是否展开。
    pub open: bool,
    /// 曝光补偿（EV）。
    pub ev: f32,
    /// 显示 Gamma。
    pub gamma: f32,
    /// 色调映射模式。
    pub tonemap: ToneMapMode,
    /// 仿色强度 `0..=1`。
    pub lut_strength: f32,
    /// 生成与导出 `.cube` 的 3D LUT 尺寸（支持 `33` 或 `65`）。
    pub lut_size: u32,
    /// 实时直方图示波器 64 档归一化数据 `[R, G, B, Luma]`（范围 `0.0..=1.0`）。
    pub scope_bins: Option<[[f32; 64]; 4]>,
    /// 是否开启分屏对比。
    pub split_enabled: bool,
    /// 分屏线位置（相对视口宽度的比例 `0..=1`）。
    pub split_fraction: f32,
    /// 是否已有可用的仿色 LUT。
    pub lut_ready: bool,
    /// 当前是否处于 scRGB HDR 输出。
    pub hdr_output: bool,
    /// 当前 SDR 白点倍率（只读展示）。
    pub sdr_white_level: f32,
    /// 状态提示（如导出结果）。
    pub status: Option<String>,
    /// 当前参考板上的可选图片条目列表（用于选择参考图与目标图）。
    pub candidates: Vec<ColorBoardCandidate>,
    /// 选中的目标图下标（被调色）。
    pub target_index: usize,
    /// 选中的参考图下标（色调来源）。
    pub ref_index: usize,
}

impl Default for ColorPanelState {
    fn default() -> Self {
        Self {
            open: false,
            ev: 0.0,
            gamma: 1.0,
            tonemap: ToneMapMode::Linear,
            lut_strength: 1.0,
            lut_size: 33,
            scope_bins: None,
            split_enabled: false,
            split_fraction: 0.5,
            lut_ready: false,
            hdr_output: false,
            sdr_white_level: 1.0,
            status: None,
            candidates: Vec::new(),
            target_index: 0,
            ref_index: 1,
        }
    }
}

impl ColorPanelState {
    /// 创建默认（收起）状态。
    pub fn new() -> Self {
        Self::default()
    }

    /// 切换浮层展开 / 收起（`M` 键）。
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// 当前曝光设置。
    pub fn exposure(&self) -> ExposureSettings {
        ExposureSettings {
            ev: self.ev,
            gamma: if self.gamma > 0.0 { self.gamma } else { 1.0 },
            mode: self.tonemap,
        }
    }

    /// 分屏线（逻辑像素 x）；未开启分屏时返回 `None`。
    pub fn split_x(&self, viewport_width: f32) -> Option<f32> {
        if self.split_enabled {
            Some(self.split_fraction.clamp(0.0, 1.0) * viewport_width.max(1.0))
        } else {
            None
        }
    }

    /// 是否应对条目启用仿色（有 LUT 且强度大于 0）。
    pub fn lut_active(&self) -> bool {
        self.lut_ready && self.lut_strength > 0.0
    }
}

/// 每帧的仿色输出：应用层据此更新渲染器曝光与条目仿色参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorPanelOutput {
    /// 浮层是否展开。
    pub open: bool,
    /// 曝光 / Gamma / 色调映射。
    pub exposure: ExposureSettings,
    /// 是否启用 3D LUT 仿色。
    pub lut_enabled: bool,
    /// 仿色强度。
    pub lut_strength: f32,
    /// 当前选择的 3D LUT 精度（`33` 或 `65`）。
    pub lut_size: u32,
    /// 分屏线（逻辑像素 x）；`None` 表示不分屏。
    pub split_x: Option<f32>,
    /// 用户是否点击了「导出 .cube」。
    pub export_cube: bool,
    /// 用户点击「一键拟合 3D LUT」：`Some((target_item_id, ref_item_id))`。
    pub fit_lut: Option<(u64, u64)>,
    /// 用户点击「重置 LUT」恢复恒等 LUT。
    pub reset_lut: bool,
}

impl Default for ColorPanelOutput {
    fn default() -> Self {
        Self {
            open: false,
            exposure: ExposureSettings::default(),
            lut_enabled: false,
            lut_strength: 0.0,
            lut_size: 33,
            split_x: None,
            export_cube: false,
            fit_lut: None,
            reset_lut: false,
        }
    }
}

/// 绘制仿色对比浮层（锚定右上角，不遮挡中心参考图）。
pub fn show_color_panel(
    ui: &mut egui::Ui,
    state: &mut ColorPanelState,
    viewport_width: f32,
) -> ColorPanelOutput {
    let mut output = ColorPanelOutput {
        open: state.open,
        exposure: state.exposure(),
        lut_enabled: state.lut_active(),
        lut_strength: state.lut_strength,
        lut_size: normalize_lut_size(state.lut_size),
        split_x: state.split_x(viewport_width),
        export_cube: false,
        fit_lut: None,
        reset_lut: false,
    };
    if !state.open {
        return output;
    }

    let ctx = ui.ctx().clone();
    let mut open = state.open;
    let mut export = false;
    let mut fit_lut: Option<(u64, u64)> = None;
    let mut reset_lut = false;

    egui::Area::new(egui::Id::unique("refcanvas-color-inspector"))
        .anchor(Align2::RIGHT_TOP, vec2(-16.0, 56.0))
        .show(&ctx, |ui| {
            let panel_w = 316.0_f32;
            let frame_resp = egui::Frame::NONE
                .fill(theme::BG_GLASS_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(14))
                .shadow(theme::SHADOW_POPOVER)
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(panel_w - 28.0);
                    let content_w = ui.available_width();

                    // ── 标题头：矢量图标 + 标题 + HDR/sRGB 微徽标 + 关闭按钮 ──
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (ic_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        paint_icon(ui.painter(), ic_rect, Icon::ColorMatch, theme::EMERALD_TEXT);
                        ui.label(
                            egui::RichText::new("色彩与 HDR 监视器")
                                .size(13.0)
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if icon_button_sized(
                                ui,
                                Icon::WinClose,
                                vec2(22.0, 22.0),
                                10.5,
                                false,
                                true,
                                "关闭色彩监视器（M）",
                            )
                            .clicked()
                            {
                                open = false;
                            }
                            if state.hdr_output {
                                theme::status_badge(
                                    ui,
                                    "HDR",
                                    theme::MAGENTA,
                                    theme::MAGENTA_SOFT,
                                );
                            } else {
                                theme::status_badge(
                                    ui,
                                    "sRGB",
                                    theme::TEXT_SECONDARY,
                                    theme::BG_ELEVATED,
                                );
                            }
                        });
                    });

                    // 输出管线信息副行
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · SDR 白点 ×{:.2}",
                            if state.hdr_output {
                                "scRGB 线性输出"
                            } else {
                                "标准 8-bit 管线"
                            },
                            state.sdr_white_level
                        ))
                        .font(FontId::monospace(10.5))
                        .color(theme::TEXT_MUTED),
                    );

                    theme::h_divider(ui);

                    // ── 实时直方图示波器（达芬奇风格 RGB + Luma 包络）──
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("实时直方图示波器")
                                .size(11.5)
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new("RGB · LUMA")
                                    .font(FontId::monospace(9.5))
                                    .color(theme::TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(5.0);
                    paint_histogram_scope(ui, state.scope_bins.as_ref(), content_w, 82.0);
                    ui.add_space(6.0);
                    theme::h_divider(ui);

                    // ── 分组一：曝光与色调映射 ──
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("曝光与色调映射")
                                .size(11.5)
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let reset_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new("重置")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("重置曝光、Gamma 与色调映射");
                            if reset_resp.hovered() {
                                ui.painter().line_segment(
                                    [
                                        pos2(reset_resp.rect.left(), reset_resp.rect.bottom()),
                                        pos2(reset_resp.rect.right(), reset_resp.rect.bottom()),
                                    ],
                                    Stroke::new(1.0, theme::TEXT_SECONDARY),
                                );
                            }
                            if reset_resp.clicked() {
                                state.ev = 0.0;
                                state.gamma = 1.0;
                                state.tonemap = ToneMapMode::Linear;
                            }
                        });
                    });
                    ui.add_space(6.0);

                    // 曝光 EV
                    slider_label_row(ui, "曝光 EV", &format!("{:+.2} EV", state.ev), true);
                    let _ = theme::studio_slider_f32(
                        ui,
                        &mut state.ev,
                        EV_RANGE,
                        content_w,
                        theme::EMERALD,
                        true,
                    );
                    ui.add_space(4.0);

                    // Gamma
                    slider_label_row(ui, "Gamma", &format!("{:.2}", state.gamma), true);
                    let _ = theme::studio_slider_f32(
                        ui,
                        &mut state.gamma,
                        GAMMA_RANGE,
                        content_w,
                        theme::EMERALD,
                        true,
                    );
                    ui.add_space(8.0);

                    // ToneMapMode 分段控制器
                    ui.label(
                        egui::RichText::new("色调映射")
                            .size(11.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(4.0);
                    show_tonemap_segmented(ui, &mut state.tonemap, content_w);

                    ui.add_space(6.0);
                    theme::h_divider(ui);
                    ui.add_space(2.0);

                    // ── 分组二：3D LUT 参考图仿色与分屏 ──
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("3D LUT 参考图仿色")
                                .size(11.5)
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            show_lut_size_segmented(ui, &mut state.lut_size);
                        });
                    });
                    ui.add_space(6.0);

                    // 内嵌圆角分组卡片
                    egui::Frame::NONE
                        .fill(theme::BG_CARD_WELL)
                        .stroke(Stroke::new(1.0, theme::HAIRLINE))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            let inner_w = ui.available_width();
                            if state.candidates.len() >= 2 {
                                let len = state.candidates.len();
                                state.target_index = state.target_index.min(len - 1);
                                state.ref_index = state.ref_index.min(len - 1);
                                if state.target_index == state.ref_index {
                                    state.ref_index = (state.target_index + 1) % len;
                                }
                                let combo_w = (inner_w - 52.0).max(120.0);
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        vec2(42.0, 22.0),
                                        egui::Label::new(
                                            egui::RichText::new("目标图")
                                                .size(11.0)
                                                .color(theme::TEXT_SECONDARY),
                                        ),
                                    );
                                    egui::ComboBox::from_id_salt("refcanvas-color-target")
                                        .width(combo_w)
                                        .selected_text(&state.candidates[state.target_index].name)
                                        .show_ui(ui, |ui| {
                                            for (i, c) in state.candidates.iter().enumerate() {
                                                ui.selectable_value(
                                                    &mut state.target_index,
                                                    i,
                                                    &c.name,
                                                );
                                            }
                                        });
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        vec2(42.0, 22.0),
                                        egui::Label::new(
                                            egui::RichText::new("参考图")
                                                .size(11.0)
                                                .color(theme::TEXT_SECONDARY),
                                        ),
                                    );
                                    egui::ComboBox::from_id_salt("refcanvas-color-ref")
                                        .width(combo_w)
                                        .selected_text(&state.candidates[state.ref_index].name)
                                        .show_ui(ui, |ui| {
                                            for (i, c) in state.candidates.iter().enumerate() {
                                                ui.selectable_value(
                                                    &mut state.ref_index,
                                                    i,
                                                    &c.name,
                                                );
                                            }
                                        });
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if theme::primary_button(ui, "一键拟合 3D LUT").clicked() {
                                        let t_id = state.candidates[state.target_index].id;
                                        let r_id = state.candidates[state.ref_index].id;
                                        fit_lut = Some((t_id, r_id));
                                    }
                                    if state.lut_ready
                                        && theme::secondary_button(ui, "重置").clicked()
                                    {
                                        reset_lut = true;
                                    }
                                });
                            } else {
                                ui.label(
                                    egui::RichText::new(
                                        "在参考板放入至少 2 张图片后，即可选择目标图与参考图一键拟合 3D LUT。",
                                    )
                                    .size(11.0)
                                    .color(theme::TEXT_MUTED),
                                );
                            }
                        });

                    ui.add_space(10.0);

                    let lut_enabled = state.lut_ready;
                    slider_label_row(
                        ui,
                        "仿色强度",
                        &format!("{:.0}%", state.lut_strength * 100.0),
                        lut_enabled,
                    );
                    let _ = theme::studio_slider_f32(
                        ui,
                        &mut state.lut_strength,
                        0.0..=1.0,
                        content_w,
                        theme::EMERALD,
                        lut_enabled,
                    );

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("分屏对比（左原图 / 右仿色）")
                                .size(11.5)
                                .color(if lut_enabled {
                                    theme::TEXT_SECONDARY
                                } else {
                                    theme::TEXT_MUTED
                                }),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(lut_enabled, |ui| {
                                let _ = theme::studio_switch(ui, &mut state.split_enabled);
                            });
                        });
                    });

                    if lut_enabled && state.split_enabled {
                        ui.add_space(6.0);
                        slider_label_row(
                            ui,
                            "分屏位置",
                            &format!("{:.0}%", state.split_fraction * 100.0),
                            true,
                        );
                        let _ = theme::studio_slider_f32(
                            ui,
                            &mut state.split_fraction,
                            0.0..=1.0,
                            content_w,
                            theme::MAGENTA,
                            true,
                        );
                    }

                    ui.add_space(10.0);
                    ui.add_enabled_ui(lut_enabled, |ui| {
                        if ui
                            .add_sized(
                                vec2(content_w, 28.0),
                                egui::Button::new(
                                    egui::RichText::new("导出 .cube LUT").size(12.0).color(
                                        if lut_enabled {
                                            theme::TEXT_PRIMARY
                                        } else {
                                            theme::TEXT_MUTED
                                        },
                                    ),
                                )
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(
                                    1.0,
                                    if lut_enabled {
                                        theme::BORDER_STRONG
                                    } else {
                                        theme::HAIRLINE
                                    },
                                ))
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .on_hover_cursor(if lut_enabled {
                                CursorIcon::PointingHand
                            } else {
                                CursorIcon::Default
                            })
                            .clicked()
                        {
                            export = true;
                        }
                    });

                    if let Some(status) = &state.status {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(status)
                                .size(11.0)
                                .color(theme::EMERALD_TEXT),
                        );
                    }
                });

            let r = frame_resp.response.rect;
            if r.width() > 30.0 {
                ui.painter().line_segment(
                    [
                        pos2(r.left() + 14.0, r.top() + 1.0),
                        pos2(r.right() - 14.0, r.top() + 1.0),
                    ],
                    Stroke::new(1.0, theme::GLASS_SPECULAR),
                );
            }
        });

    state.open = open;
    output.open = state.open;
    output.exposure = state.exposure();
    output.lut_enabled = state.lut_active();
    output.lut_strength = state.lut_strength;
    output.lut_size = normalize_lut_size(state.lut_size);
    output.split_x = state.split_x(viewport_width);
    output.export_cube = export;
    output.fit_lut = fit_lut;
    output.reset_lut = reset_lut;
    output
}

#[inline]
fn normalize_lut_size(size: u32) -> u32 {
    if size == 65 { 65 } else { 33 }
}

fn show_lut_size_segmented(ui: &mut egui::Ui, current: &mut u32) {
    let cur = normalize_lut_size(*current);
    *current = cur;
    egui::Frame::NONE
        .fill(theme::BG_TRACK)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (val, label) in [(33u32, "33³"), (65u32, "65³")] {
                    let active = cur == val;
                    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 18.0), Sense::click());
                    if active {
                        theme::paint_glass_card(
                            ui.painter(),
                            rect,
                            4,
                            theme::BG_ELEVATED,
                            theme::BORDER_STRONG,
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(4),
                            Color32::from_rgba_unmultiplied_const(255, 255, 255, 10),
                        );
                    }
                    let fg = if active {
                        theme::EMERALD_TEXT
                    } else if resp.hovered() {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::monospace(10.0),
                        fg,
                    );
                    if resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if val == 65 {
                            "高精度 65³ 3D LUT（适合导出达芬奇调色）"
                        } else {
                            "标准 33³ 3D LUT（实时拟合更快）"
                        })
                        .clicked()
                    {
                        *current = val;
                    }
                }
            });
        });
}

/// 达芬奇风格实时 RGB + Luma 64 档直方图示波器卡片。
fn paint_histogram_scope(
    ui: &mut egui::Ui,
    bins: Option<&[[f32; 64]; 4]>,
    width: f32,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(120.0), height), Sense::hover());
    let cr = CornerRadius::same(8);
    let painter = ui.painter();
    painter.rect_filled(rect, cr, theme::BG_CANVAS);
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0, theme::HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(4.0, 6.0));
    let scope_painter = ui.painter_at(inner);

    // 4 条极细虚线水平参考网格
    let grid_col = Color32::from_rgba_unmultiplied_const(255, 255, 255, 14);
    for frac in [0.2_f32, 0.4, 0.6, 0.8] {
        let y = inner.bottom() - inner.height() * frac;
        let mut x = inner.left();
        while x < inner.right() {
            let x_end = (x + 4.0).min(inner.right());
            scope_painter.line_segment([pos2(x, y), pos2(x_end, y)], Stroke::new(1.0, grid_col));
            x += 8.0;
        }
    }
    // 3 条极淡纵向四分位参考线
    let v_grid_col = Color32::from_rgba_unmultiplied_const(255, 255, 255, 9);
    for frac in [0.25_f32, 0.5, 0.75] {
        let x = inner.left() + inner.width() * frac;
        scope_painter.line_segment(
            [pos2(x, inner.top()), pos2(x, inner.bottom())],
            Stroke::new(1.0, v_grid_col),
        );
    }

    let Some(data) = bins else {
        scope_painter.text(
            inner.center(),
            Align2::CENTER_CENTER,
            "拖入图片后显示实时直方图",
            FontId::proportional(11.0),
            theme::TEXT_MUTED,
        );
        return;
    };

    let channels: [([f32; 64], Color32, Color32); 3] = [
        (
            data[0],
            Color32::from_rgba_unmultiplied(248, 81, 96, 48),
            Color32::from_rgba_unmultiplied(248, 81, 96, 175),
        ),
        (
            data[1],
            Color32::from_rgba_unmultiplied(45, 212, 130, 44),
            Color32::from_rgba_unmultiplied(45, 212, 130, 170),
        ),
        (
            data[2],
            Color32::from_rgba_unmultiplied(56, 152, 255, 50),
            Color32::from_rgba_unmultiplied(56, 152, 255, 185),
        ),
    ];

    for (series, fill_col, stroke_col) in channels {
        paint_scope_area(&scope_painter, inner, &series, fill_col, stroke_col, 1.15);
    }

    // Crisp 白色 Luma 亮度包络线
    let luma_pts = scope_curve_points(inner, &data[3]);
    scope_painter.add(egui::Shape::line(
        luma_pts,
        Stroke::new(1.35, Color32::from_rgba_unmultiplied(244, 245, 248, 224)),
    ));
}

fn scope_curve_points(bounds: Rect, series: &[f32; 64]) -> Vec<egui::Pos2> {
    let mut pts = Vec::with_capacity(64);
    let n = (series.len() - 1) as f32;
    for (i, &val) in series.iter().enumerate() {
        let t = i as f32 / n;
        let v = val.clamp(0.0, 1.0);
        pts.push(pos2(
            bounds.left() + bounds.width() * t,
            bounds.bottom() - bounds.height() * v,
        ));
    }
    pts
}

fn paint_scope_area(
    painter: &egui::Painter,
    bounds: Rect,
    series: &[f32; 64],
    fill: Color32,
    stroke: Color32,
    stroke_width: f32,
) {
    let top_pts = scope_curve_points(bounds, series);
    let base_y = bounds.bottom();
    let mut mesh = egui::epaint::Mesh::default();
    for (i, &top_p) in top_pts.iter().enumerate() {
        mesh.colored_vertex(top_p, fill);
        mesh.colored_vertex(pos2(top_p.x, base_y), Color32::TRANSPARENT);
        if i > 0 {
            let cur = (i * 2) as u32;
            let prev = cur - 2;
            mesh.add_triangle(prev, prev + 1, cur);
            mesh.add_triangle(cur, prev + 1, cur + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.add(egui::Shape::line(
        top_pts,
        Stroke::new(stroke_width, stroke),
    ));
}

fn slider_label_row(ui: &mut egui::Ui, label: &str, value_text: &str, enabled: bool) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(11.5).color(if enabled {
            theme::TEXT_SECONDARY
        } else {
            theme::TEXT_MUTED
        }));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value_text)
                    .font(FontId::monospace(11.0))
                    .color(if enabled {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    }),
            );
        });
    });
}

fn show_tonemap_segmented(ui: &mut egui::Ui, current: &mut ToneMapMode, total_width: f32) {
    let modes = [
        ToneMapMode::Linear,
        ToneMapMode::Aces,
        ToneMapMode::Reinhard,
    ];
    let outer_rect_pad = 3.0_f32;
    let gap = 2.0_f32;
    let inner_w = (total_width - outer_rect_pad * 2.0 - gap * 2.0).max(60.0);
    let seg_w = inner_w / 3.0;

    egui::Frame::NONE
        .fill(theme::BG_TRACK)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for mode in modes {
                    let active = *current == mode;
                    let (rect, resp) = ui.allocate_exact_size(vec2(seg_w, 24.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    if active {
                        theme::paint_glass_card(
                            ui.painter(),
                            rect,
                            6,
                            theme::BG_ELEVATED,
                            theme::BORDER_STRONG,
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(6),
                            Color32::from_rgba_unmultiplied_const(255, 255, 255, 10),
                        );
                    }
                    let fg = if active || resp.hovered() {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let font = FontId::proportional(11.5);
                    let galley = ui
                        .painter()
                        .layout_no_wrap(mode.label().to_string(), font, fg);
                    let text_pos = Rect::from_center_size(rect.center(), galley.size()).min;
                    ui.painter().galley(text_pos, galley, fg);
                    if resp.clicked() {
                        *current = mode;
                    }
                }
            });
        });
}

impl ColorPanelState {
    /// 绘制仿色浮层（Apple 重构版入口：视口宽度取当前屏幕宽度）。
    pub fn show(&mut self, ui: &mut egui::Ui) -> ColorPanelOutput {
        let viewport_width = ui.ctx().content_rect().width().max(1.0);
        show_color_panel(ui, self, viewport_width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_panel_is_closed_and_neutral() {
        let state = ColorPanelState::new();
        assert!(!state.open);
        assert_eq!(state.ev, 0.0);
        assert_eq!(state.gamma, 1.0);
        assert_eq!(state.tonemap, ToneMapMode::Linear);
        assert_eq!(state.lut_size, 33);
        assert!(state.scope_bins.is_none());
        assert!(!state.lut_active());
        assert_eq!(state.split_x(1280.0), None);
    }

    #[test]
    fn lut_size_normalizes_to_33_or_65() {
        assert_eq!(normalize_lut_size(33), 33);
        assert_eq!(normalize_lut_size(65), 65);
        assert_eq!(normalize_lut_size(17), 33);
    }

    #[test]
    fn color_panel_renders_with_histogram_scope_headless() {
        let ctx = egui::Context::default();
        let mut state = ColorPanelState::new();
        state.open = true;
        state.scope_bins = Some([[0.4; 64]; 4]);
        let mut out = ColorPanelOutput::default();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            out = show_color_panel(ui, &mut state, 1280.0);
        });
        frame.textures_delta.clear();
        assert!(out.open);
        assert_eq!(out.lut_size, 33);
    }

    #[test]
    fn split_x_scales_fraction_by_viewport_width() {
        let mut state = ColorPanelState::new();
        state.split_enabled = true;
        state.split_fraction = 0.25;
        assert_eq!(state.split_x(1600.0), Some(400.0));
        state.split_fraction = 1.5;
        assert_eq!(state.split_x(1600.0), Some(1600.0));
    }

    #[test]
    fn lut_active_requires_ready_and_positive_strength() {
        let mut state = ColorPanelState::new();
        state.lut_strength = 0.8;
        assert!(!state.lut_active());
        state.lut_ready = true;
        assert!(state.lut_active());
        state.lut_strength = 0.0;
        assert!(!state.lut_active());
    }
}
