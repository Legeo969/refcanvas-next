//! RefCanvas Next Obsidian Studio Pro 暗色设计系统（macOS Sequoia / Apple Pro 视觉令牌）。
//!
//! - 深邃柔和分层炭黑表面：画布 `#0E0F12` -> 侧栏 `#141519` -> 顶栏 `#15161B` -> 表面 `#191B20` -> 卡片 `#202229` -> 悬停 `#292C35`
//! - 保留 Obsidian + Emerald 品牌配色（`#2DD482`）搭配按素材类型区分的语义色
//! - 单边 1px 极细分割线（[`paint_panel_edge`] / [`h_divider`] / [`v_divider`]）与玻璃立体卡片（[`paint_glass_card`]）
//! - 全套自绘 Studio 控件：[`studio_slider`]、[`studio_slider_f32`]、[`studio_switch`]、[`studio_search_field`]、[`keycap_badge`]、[`keycap`]

use std::ops::RangeInclusive;

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Pos2, Rect, Response, Sense, Shadow,
    Stroke, StrokeKind, Visuals, pos2, vec2,
};
use refcanvas_core::AssetKind;

use crate::icons::{Icon, paint_icon};

// ── 表面层级（Obsidian Studio Pro 深邃炭黑）──────────────────────────────────

/// 无限画布 / 媒体舞台最深背景（`#0E0F12`）。
pub const BG_CANVAS: Color32 = Color32::from_rgb(14, 15, 18);
/// 44px 统一无边框顶栏背景（`#15161B`）。
pub const BG_TITLEBAR: Color32 = Color32::from_rgb(21, 22, 27);
/// 220px 左侧导航栏与检查器底色（`#141519`）。
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(20, 21, 25);
/// 浏览器/工具栏表面（`#191B20`）。
pub const BG_SURFACE: Color32 = Color32::from_rgb(25, 27, 32);
/// 卡片 / 悬浮胶囊 / 输入框底色（`#202229`）。
pub const BG_ELEVATED: Color32 = Color32::from_rgb(32, 34, 41);
/// 控件悬停态底色（`#292C35`）。
pub const BG_HOVER: Color32 = Color32::from_rgb(41, 44, 53);
/// 分段控制器 / 进度条槽位背景（`#101115`）。
pub const BG_TRACK: Color32 = Color32::from_rgb(16, 17, 21);
/// 内嵌卡片凹槽底色（`#121318`）。
pub const BG_CARD_WELL: Color32 = Color32::from_rgb(18, 19, 24);
/// 半透明毛玻璃 HUD 底色。
pub const BG_GLASS: Color32 = Color32::from_rgba_unmultiplied_const(24, 26, 32, 238);
/// 悬浮面板深色玻璃底色（略高于 `BG_GLASS` 不透明度，适合浮层菜单与控制胶囊）。
pub const BG_GLASS_CARD: Color32 = Color32::from_rgba_unmultiplied_const(26, 28, 35, 244);

// ── 极细高光描边（1px Hairline）──────────────────────────────────────────────

/// 极柔单边分割线（`rgba(255, 255, 255, 0.055)`，消除面板交界双线亮缝）。
pub const HAIRLINE: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 14);
/// 极细分割线（`rgba(255, 255, 255, 0.06)`）。
pub const BORDER_SUBTLE: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 16);
/// 卡片 / 悬浮胶囊描边（`rgba(255, 255, 255, 0.11)`）。
pub const BORDER_STRONG: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 28);
/// 悬浮卡片 / 胶囊顶部 1px 微高光（`rgba(255, 255, 255, 0.10)`）。
pub const GLASS_SPECULAR: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 26);
/// 卡片顶部微高光（营造精致立体层级）。
pub const BORDER_HIGHLIGHT: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 40);

// ── 文本层级（Label Hierarchy）───────────────────────────────────────────────

/// 主文本（高可读柔白 `#F4F5F8`）。
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(244, 245, 248);
/// 次级文本（`#9CA3AF`）。
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(156, 163, 175);
/// 弱提示 / 路径 / 遥测文本（`#646B7A`）。
pub const TEXT_MUTED: Color32 = Color32::from_rgb(100, 107, 122);

// ── 语义强调色（Studio Pro Accents）──────────────────────────────────────────

/// 品牌主强调色（Emerald `#2DD482`）。
pub const EMERALD: Color32 = Color32::from_rgb(45, 212, 130);
/// 强调文字色（高对比柔绿 `#4AE894`）。
pub const EMERALD_TEXT: Color32 = Color32::from_rgb(74, 232, 148);
/// 激活胶囊柔和半透明底色。
pub const EMERALD_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(45, 212, 130, 30);
/// 激活胶囊柔和描边。
pub const EMERALD_BORDER: Color32 = Color32::from_rgba_unmultiplied_const(45, 212, 130, 92);

/// 兼容旧引用的强调色别名。
pub const ACCENT: Color32 = EMERALD;
pub const ACCENT_SOFT: Color32 = EMERALD_SOFT;

/// 文件夹暖金色。
pub const FOLDER_GOLD: Color32 = Color32::from_rgb(240, 184, 76);
pub const FOLDER_GOLD_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(240, 184, 76, 26);
/// 系统蓝（选中态 / 图片 / 信息徽标）。
pub const BLUE_ACCENT: Color32 = Color32::from_rgb(56, 152, 255);
pub const BLUE_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(56, 152, 255, 32);
/// 音频青色徽标。
pub const CYAN_ACCENT: Color32 = Color32::from_rgb(34, 211, 238);
pub const CYAN_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(34, 211, 238, 30);
/// HDR / 广色域紫色徽标。
pub const MAGENTA: Color32 = Color32::from_rgb(178, 122, 255);
pub const MAGENTA_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(178, 122, 255, 32);
/// 视频 / 警告 / 星标琥珀色。
pub const AMBER: Color32 = Color32::from_rgb(245, 166, 35);
pub const AMBER_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(245, 166, 35, 30);
/// PDF / 危险操作玫红色。
pub const DANGER: Color32 = Color32::from_rgb(248, 81, 96);
pub const DANGER_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(248, 81, 96, 30);

// ── 阴影预设 ─────────────────────────────────────────────────────────────────

/// 卡片微抬阴影。
pub const SHADOW_CARD: Shadow = Shadow {
    offset: [0, 4],
    blur: 16,
    spread: 0,
    color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 96),
};
/// 阴影预设（深邃柔和悬浮阴影）。
pub const SHADOW_FLOATING: Shadow = Shadow {
    offset: [0, 10],
    blur: 28,
    spread: 0,
    color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 140),
};
/// 弹层 / 菜单 / 预览框柔和深阴影。
pub const SHADOW_POPOVER: Shadow = Shadow {
    offset: [0, 14],
    blur: 36,
    spread: 0,
    color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 170),
};

/// 面板单边分割线方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelEdge {
    /// 上边缘。
    Top,
    /// 下边缘。
    Bottom,
    /// 左边缘。
    Left,
    /// 右边缘。
    Right,
}

/// 在指定矩形的单侧绘制 1px 极柔分割线（[`HAIRLINE`]），避免四边描边造成的双线亮缝。
pub fn paint_panel_edge(painter: &egui::Painter, rect: Rect, edge: PanelEdge) {
    let stroke = Stroke::new(1.0, HAIRLINE);
    match edge {
        PanelEdge::Top => {
            let y = rect.top() + 0.5;
            painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], stroke);
        }
        PanelEdge::Bottom => {
            let y = rect.bottom() - 0.5;
            painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], stroke);
        }
        PanelEdge::Left => {
            let x = rect.left() + 0.5;
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
        }
        PanelEdge::Right => {
            let x = rect.right() - 0.5;
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
        }
    }
}

/// 绘制具有 macOS 玻璃立体感的圆角卡片（底色 + 1px 内描边 + 顶部 1px 微高光）。
pub fn paint_glass_card(
    painter: &egui::Painter,
    rect: Rect,
    radius: u8,
    fill: Color32,
    stroke: Color32,
) {
    let cr = CornerRadius::same(radius);
    painter.rect_filled(rect, cr, fill);
    if stroke.a() > 0 {
        painter.rect_stroke(rect, cr, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    let inset = (radius as f32).max(4.0);
    if rect.width() > inset * 2.0 + 4.0 {
        let y = rect.top() + 1.0;
        painter.line_segment(
            [pos2(rect.left() + inset, y), pos2(rect.right() - inset, y)],
            Stroke::new(1.0, GLASS_SPECULAR),
        );
    }
}

/// 绘制精致的 1px 居中竖分割线（替代刺眼的全高 `ui.separator()`）。
pub fn v_divider(ui: &mut egui::Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(7.0, height.max(8.0)), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [pos2(x, rect.top()), pos2(x, rect.bottom())],
        Stroke::new(1.0, HAIRLINE),
    );
}

/// 绘制精致的 1px 极细横分割线（[`HAIRLINE`]）。
pub fn h_divider(ui: &mut egui::Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, HAIRLINE),
    );
}

/// 按资产类型返回对应的语义前景色与柔和底色（用于徽标、占位图标、类型指示灯）。
pub fn kind_accent(kind: AssetKind) -> (Color32, Color32) {
    match kind {
        AssetKind::Image => (BLUE_ACCENT, BLUE_SOFT),
        AssetKind::ExrHdr => (MAGENTA, MAGENTA_SOFT),
        AssetKind::Video => (AMBER, AMBER_SOFT),
        AssetKind::Audio => (CYAN_ACCENT, CYAN_SOFT),
        AssetKind::Model3D => (EMERALD_TEXT, EMERALD_SOFT),
        AssetKind::Pdf => (DANGER, DANGER_SOFT),
        AssetKind::Sequence => (BLUE_ACCENT, BLUE_SOFT),
        AssetKind::Note => (FOLDER_GOLD, FOLDER_GOLD_SOFT),
    }
}

/// 将 Obsidian Studio Pro 暗色主题与 macOS 风格浮层滚动条/间距一次性注入 `egui::Context`。
pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_SURFACE;
    visuals.window_fill = BG_GLASS_CARD;
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_shadow = SHADOW_POPOVER;
    visuals.window_highlight_topmost = false;
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.popup_shadow = SHADOW_POPOVER;
    visuals.indent_has_left_vline = false;
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.extreme_bg_color = BG_TRACK;
    visuals.code.bg_color = BG_ELEVATED;
    visuals.hyperlink_color = BLUE_ACCENT;
    visuals.selection.bg_fill = EMERALD_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, EMERALD_BORDER);

    visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = EMERALD_SOFT;
    visuals.widgets.active.weak_bg_fill = EMERALD_SOFT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, EMERALD_BORDER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, EMERALD_TEXT);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.widgets.open.bg_fill = BG_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.visuals = visuals.clone();
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.window_margin = Margin::same(14);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.combo_height = 240.0;
        style.spacing.tooltip_width = 320.0;
        style.spacing.icon_width = 14.0;
        style.spacing.icon_spacing = 6.0;

        let mut scroll = egui::style::ScrollStyle::floating();
        scroll.bar_width = 5.0;
        scroll.floating_width = 4.0;
        scroll.floating_allocated_width = 0.0;
        scroll.bar_outer_margin = 3.0;
        scroll.bar_inner_margin = 2.0;
        style.spacing.scroll = scroll;
    });
}

/// 绘制精简胶囊按钮（无激活时轻盈透明，激活时柔和染色与微高光）。
pub fn pill_button(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let (fill, stroke, text_color) = if active {
        (EMERALD_SOFT, Stroke::new(1.0, EMERALD_BORDER), EMERALD_TEXT)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, TEXT_SECONDARY)
    };
    let resp = ui
        .add(
            egui::Button::new(egui::RichText::new(label).size(12.0).color(text_color))
                .fill(fill)
                .stroke(stroke)
                .corner_radius(CornerRadius::same(7))
                .min_size(vec2(0.0, 24.0)),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if active && resp.rect.width() > 14.0 {
        let y = resp.rect.top() + 1.0;
        ui.painter().line_segment(
            [
                pos2(resp.rect.left() + 6.0, y),
                pos2(resp.rect.right() - 6.0, y),
            ],
            Stroke::new(1.0, GLASS_SPECULAR),
        );
    }
    resp
}

/// 绘制主操作按钮（Studio Primary Action Button）。
pub fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let resp = ui
        .add(
            egui::Button::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .strong()
                    .color(Color32::from_rgb(8, 22, 15)),
            )
            .fill(EMERALD)
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            ))
            .corner_radius(CornerRadius::same(8))
            .min_size(vec2(0.0, 28.0)),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.rect.width() > 16.0 {
        let y = resp.rect.top() + 1.0;
        ui.painter().line_segment(
            [
                pos2(resp.rect.left() + 7.0, y),
                pos2(resp.rect.right() - 7.0, y),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 64)),
        );
    }
    resp
}

/// 绘制次级操作按钮（柔和炭灰底色 + 1px 极细边框 + 顶部微高光）。
pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let resp = ui
        .add(
            egui::Button::new(egui::RichText::new(label).size(12.0).color(TEXT_PRIMARY))
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(8))
                .min_size(vec2(0.0, 26.0)),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.rect.width() > 16.0 {
        let y = resp.rect.top() + 1.0;
        ui.painter().line_segment(
            [
                pos2(resp.rect.left() + 7.0, y),
                pos2(resp.rect.right() - 7.0, y),
            ],
            Stroke::new(1.0, GLASS_SPECULAR),
        );
    }
    resp
}

/// 绘制紧凑状态徽标（HDR / 格式标签等）。
pub fn status_badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    let border = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 44);
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(10.5).strong().color(fg));
        });
}

/// macOS 风格 34×18 圆角拨动开关。
pub fn studio_switch(ui: &mut egui::Ui, checked: &mut bool) -> Response {
    let size = vec2(34.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }

    let t = ui.ctx().animate_bool_responsive(resp.id, *checked);
    let painter = ui.painter();
    let cr = CornerRadius::same(9);

    let bg = lerp_color(BG_ELEVATED, EMERALD, t);
    let border = if *checked {
        Color32::from_rgba_unmultiplied(EMERALD.r(), EMERALD.g(), EMERALD.b(), 180)
    } else if resp.hovered() {
        BORDER_HIGHLIGHT
    } else {
        BORDER_STRONG
    };
    if t > 0.05 {
        let glow = Color32::from_rgba_unmultiplied(
            EMERALD.r(),
            EMERALD.g(),
            EMERALD.b(),
            (36.0 * t) as u8,
        );
        painter.rect_filled(rect.expand(1.5), CornerRadius::same(10), glow);
    }
    painter.rect_filled(rect, cr, bg);
    painter.rect_stroke(rect, cr, Stroke::new(1.0, border), StrokeKind::Inside);

    let knob_r = 6.8_f32;
    let x_min = rect.left() + 9.0;
    let x_max = rect.right() - 9.0;
    let knob_c = pos2(x_min + (x_max - x_min) * t, rect.center().y);
    let knob_col = lerp_color(Color32::from_rgb(192, 198, 210), Color32::WHITE, t);

    // 柔和下投影
    painter.circle_filled(
        pos2(knob_c.x, knob_c.y + 1.0),
        knob_r,
        Color32::from_rgba_unmultiplied(0, 0, 0, 90),
    );
    painter.circle_filled(knob_c, knob_r, knob_col);

    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// 单层圆角胶囊搜索框（内部无边框 `TextEdit`，彻底消除双重边框）。
///
/// 左侧绘 [`Icon::Search`]，非空时右侧出现可点击清空小 `×`；聚焦时外框轻亮 `EMERALD_BORDER`。
pub fn studio_search_field(
    ui: &mut egui::Ui,
    query: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let total_w = width.max(96.0);
    let height = 28.0_f32;
    let (rect, bg_resp) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());

    let clear_reserve = if query.is_empty() { 8.0 } else { 24.0 };
    let text_rect = Rect::from_min_max(
        pos2(rect.left() + 28.0, rect.top() + 3.0),
        pos2(rect.right() - clear_reserve, rect.bottom() - 3.0),
    );

    let edit_id = bg_resp.id.with("studio_search_input");
    let focused = ui.ctx().memory(|m| m.has_focus(edit_id));
    let cr = CornerRadius::same(14);
    let painter = ui.painter();

    if focused {
        painter.rect_filled(
            rect.expand(1.5),
            CornerRadius::same(15),
            Color32::from_rgba_unmultiplied(EMERALD.r(), EMERALD.g(), EMERALD.b(), 26),
        );
    }
    let stroke = if focused {
        Stroke::new(1.0, EMERALD_BORDER)
    } else {
        Stroke::new(1.0, BORDER_SUBTLE)
    };
    painter.rect_filled(rect, cr, BG_CARD_WELL);
    painter.rect_stroke(rect, cr, stroke, StrokeKind::Inside);

    // 左侧放大镜图标
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 14.5, rect.center().y), vec2(13.0, 13.0));
    let icon_col = if focused { EMERALD_TEXT } else { TEXT_MUTED };
    paint_icon(painter, icon_rect, Icon::Search, icon_col);

    // 内部零边框单行输入框
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let mut resp = child.add_sized(
        text_rect.size(),
        egui::TextEdit::singleline(query)
            .id(edit_id)
            .frame(egui::Frame::NONE)
            .margin(Margin::ZERO)
            .font(FontId::proportional(12.0))
            .text_color(TEXT_PRIMARY)
            .hint_text(egui::RichText::new(hint).size(12.0).color(TEXT_MUTED)),
    );

    // 非空时右侧可点击清空小叉
    if !query.is_empty() {
        let clear_rect =
            Rect::from_center_size(pos2(rect.right() - 13.0, rect.center().y), vec2(18.0, 18.0));
        let clear_resp = ui
            .interact(clear_rect, edit_id.with("clear"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if clear_resp.hovered() {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.5, BG_HOVER);
        }
        paint_icon(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), vec2(10.0, 10.0)),
            Icon::CloseSmall,
            if clear_resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
        );
        if clear_resp.clicked() {
            query.clear();
            resp.mark_changed();
            resp.request_focus();
        }
    }

    resp
}

/// 在画布/HUD 的指定中心点绘制快捷键键帽徽标，并返回实际绘制宽度。
pub fn keycap_badge(painter: &egui::Painter, center: Pos2, text: &str) -> f32 {
    let font = FontId::monospace(10.0);
    let galley = painter.layout_no_wrap(text.to_string(), font, TEXT_SECONDARY);
    let w = (galley.size().x + 10.0).max(18.0);
    let h = 17.0_f32;
    let rect = Rect::from_center_size(center, vec2(w, h));
    let cr = CornerRadius::same(4);
    painter.rect_filled(rect, cr, BG_ELEVATED);
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0, BORDER_STRONG),
        StrokeKind::Inside,
    );
    painter.line_segment(
        [
            pos2(rect.left() + 3.0, rect.top() + 1.0),
            pos2(rect.right() - 3.0, rect.top() + 1.0),
        ],
        Stroke::new(1.0, GLASS_SPECULAR),
    );
    painter.galley(
        Align2::CENTER_CENTER.anchor_size(center, galley.size()).min,
        galley,
        TEXT_SECONDARY,
    );
    w
}

/// 在流式布局中绘制精致快捷键键帽徽标。
pub fn keycap(ui: &mut egui::Ui, text: &str) {
    let font = FontId::monospace(10.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, TEXT_SECONDARY);
    let w = (galley.size().x + 10.0).max(18.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 17.0), Sense::hover());
    keycap_badge(ui.painter(), rect.center(), text);
}

/// 便捷版 `f32` 自绘极细滑杆（委托至 [`studio_slider`]）。
pub fn studio_slider_f32(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    width: f32,
    accent: Color32,
    enabled: bool,
) -> (Response, bool) {
    let mut v = *value as f64;
    let (resp, changed) = studio_slider(
        ui,
        &mut v,
        *range.start() as f64,
        *range.end() as f64,
        width,
        accent,
        enabled,
    );
    if changed {
        *value = v as f32;
    }
    (resp, changed)
}

/// 自绘 Pro 级极细滑杆（4px 圆角轨道 + 柔和填充 + 带微阴影纯白圆点），支持点击直达与拖拽。
///
/// 返回 `(Response, bool)`，其中 `bool` 表示数值本帧发生了变化。
pub fn studio_slider(
    ui: &mut egui::Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    width: f32,
    accent: Color32,
    enabled: bool,
) -> (Response, bool) {
    let height = 20.0_f32;
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(width.max(40.0), height), sense);
    let pad = 7.0_f32;
    let rail_left = rect.left() + pad;
    let rail_right = (rect.right() - pad).max(rail_left + 1.0);
    let rail_w = rail_right - rail_left;
    let cy = rect.center().y;

    let mut changed = false;
    let span = (max - min).max(1.0e-6);
    if enabled
        && (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - rail_left) / rail_w).clamp(0.0, 1.0) as f64;
        let next = min + t * span;
        if (next - *value).abs() > 1.0e-6 {
            *value = next;
            changed = true;
        }
    }

    let frac = ((*value - min) / span).clamp(0.0, 1.0) as f32;
    let knob_x = rail_left + rail_w * frac;
    let active_hover = enabled && (resp.hovered() || resp.dragged());
    let rail_h = if active_hover { 4.5 } else { 3.5 };
    let rail_rect = Rect::from_min_max(
        pos2(rail_left, cy - rail_h * 0.5),
        pos2(rail_right, cy + rail_h * 0.5),
    );

    let painter = ui.painter();
    // 轨道底槽
    painter.rect_filled(rail_rect, CornerRadius::same(3), BG_TRACK);
    painter.rect_stroke(
        rail_rect,
        CornerRadius::same(3),
        Stroke::new(1.0, HAIRLINE),
        StrokeKind::Inside,
    );

    // 已播放 / 已填充进度
    if frac > 0.001 {
        let fill_rect = Rect::from_min_max(
            pos2(rail_left, cy - rail_h * 0.5),
            pos2(knob_x.max(rail_left + 2.0), cy + rail_h * 0.5),
        );
        let fill_col = if enabled { accent } else { TEXT_MUTED };
        painter.rect_filled(fill_rect, CornerRadius::same(3), fill_col);
    }

    // 带柔和投影的纯白精致圆点（悬停/拖拽时轻微放大并带淡色光晕）
    if enabled {
        let knob_r = if resp.dragged() {
            6.6
        } else if resp.hovered() {
            6.0
        } else {
            5.0
        };
        if active_hover {
            painter.circle_filled(
                pos2(knob_x, cy),
                knob_r + 3.5,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 40),
            );
        }
        // 微阴影
        painter.circle_filled(
            pos2(knob_x, cy + 1.0),
            knob_r + 0.3,
            Color32::from_rgba_unmultiplied(0, 0, 0, 115),
        );
        painter.circle_filled(pos2(knob_x, cy), knob_r, Color32::WHITE);
        painter.circle_stroke(
            pos2(knob_x, cy),
            knob_r,
            Stroke::new(
                1.0,
                if active_hover {
                    accent
                } else {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 48)
                },
            ),
        );
    }

    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    (resp, changed)
}

#[inline]
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| ((x as f32) + (y as f32 - x as f32) * f).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}
