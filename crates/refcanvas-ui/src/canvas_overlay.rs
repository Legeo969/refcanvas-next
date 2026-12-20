//! 画布矢量叠加层：选中边界框与 Apple/Figma 圆形四角手柄、磁吸辅助线、空画布引导与穿透提示。
//!
//! 严格裁剪在画布可视区内（绝不越界覆盖顶栏、左侧导航栏或底栏）。

use egui::{Align2, Color32, CornerRadius, FontId, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::icons::{Icon, paint_icon};
use crate::theme;

/// 每帧传给画布叠加层的屏幕空间数据。
#[derive(Debug, Clone, Default)]
pub struct CanvasOverlayData {
    /// 当前选中条目在屏幕空间的包围盒 `[left, top, right, bottom]`（逻辑像素）。
    pub selection_rect: Option<[f32; 4]>,
    /// 多选时其余选中项在屏幕空间的包围盒列表。
    pub extra_selection_rects: Vec<[f32; 4]>,
    /// 空地拖拽框选的屏幕空间选区矩形 `[left, top, right, bottom]`。
    pub marquee_rect: Option<[f32; 4]>,
    /// 当前选中条目是否处于锁定状态（柔和琥珀边框 + 右上角挂锁微徽标）。
    pub selected_locked: bool,
    /// 当前活跃的 Figma 磁吸辅助线（屏幕逻辑像素起点与终点）。
    pub snap_guides: Vec<([f32; 2], [f32; 2])>,
    /// 当前画布条目总数（为 0 时显示轻量空画布引导）。
    pub item_count: usize,
    /// 当前窗口是否处于透明穿透模式。
    pub click_through: bool,
}

/// 在画布可视区域内绘制选中框、磁吸线与空画布引导。
pub fn show_canvas_overlay(ui: &egui::Ui, data: &CanvasOverlayData) {
    let viewport = ui.available_rect_before_wrap();
    let painter = ui.painter().with_clip_rect(viewport);

    // 1. Figma 风格洋红磁吸辅助线
    for &(start, end) in &data.snap_guides {
        let a = pos2(start[0], start[1]);
        let b = pos2(end[0], end[1]);
        painter.line_segment([a, b], Stroke::new(1.25, theme::MAGENTA));
        painter.circle_filled(a, 2.5, theme::MAGENTA);
        painter.circle_filled(b, 2.5, theme::MAGENTA);
    }

    // 2. 多选辅助选中框（细描边）
    let extra_color = if data.selected_locked {
        Color32::from_rgba_unmultiplied(theme::AMBER.r(), theme::AMBER.g(), theme::AMBER.b(), 190)
    } else {
        Color32::from_rgba_unmultiplied(
            theme::EMERALD.r(),
            theme::EMERALD.g(),
            theme::EMERALD.b(),
            205,
        )
    };
    for &[left, top, right, bottom] in &data.extra_selection_rects {
        let rect = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.25, extra_color),
            StrokeKind::Outside,
        );
    }

    // 2.1. 主选中参考图的 Apple/Figma 边界框（锁定态改用柔和琥珀细边 + 右上角挂锁微徽标）
    if let Some([left, top, right, bottom]) = data.selection_rect {
        let rect = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        if data.selected_locked {
            let amber_edge = Color32::from_rgba_unmultiplied(
                theme::AMBER.r(),
                theme::AMBER.g(),
                theme::AMBER.b(),
                220,
            );
            painter.rect_stroke(
                rect,
                CornerRadius::same(2),
                Stroke::new(1.5, amber_edge),
                StrokeKind::Outside,
            );
            // 右上角精致微型挂锁徽标
            let badge = Rect::from_center_size(
                pos2(rect.right() - 12.0, rect.top() + 12.0),
                vec2(18.0, 18.0),
            );
            painter.rect_filled(
                badge,
                CornerRadius::same(5),
                Color32::from_rgba_unmultiplied_const(44, 34, 18, 228),
            );
            painter.rect_stroke(
                badge,
                CornerRadius::same(5),
                Stroke::new(1.0, amber_edge),
                StrokeKind::Inside,
            );
            paint_icon(
                &painter,
                Rect::from_center_size(badge.center(), vec2(10.5, 10.5)),
                Icon::Lock,
                theme::AMBER,
            );
        } else {
            painter.rect_stroke(
                rect,
                CornerRadius::same(2),
                Stroke::new(1.5, theme::EMERALD),
                StrokeKind::Outside,
            );
            let corners = [
                rect.left_top(),
                rect.right_top(),
                rect.left_bottom(),
                rect.right_bottom(),
            ];
            for corner in corners {
                let handle = Rect::from_center_size(corner, vec2(9.0, 9.0));
                let shadow_rect = handle.expand(1.0);
                painter.rect_filled(
                    shadow_rect,
                    CornerRadius::same(3),
                    Color32::from_rgba_unmultiplied(0, 0, 0, 128),
                );
                painter.rect_filled(handle, CornerRadius::same(3), Color32::WHITE);
                painter.rect_stroke(
                    handle,
                    CornerRadius::same(3),
                    Stroke::new(1.5, theme::EMERALD),
                    StrokeKind::Inside,
                );
            }
        }
    }

    // 2.2. 空地拖拽框选的半透明 Emerald 选区矩形
    if let Some([left, top, right, bottom]) = data.marquee_rect {
        let rect = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        painter.rect_filled(
            rect,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(
                theme::EMERALD.r(),
                theme::EMERALD.g(),
                theme::EMERALD.b(),
                28,
            ),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(
                    theme::EMERALD.r(),
                    theme::EMERALD.g(),
                    theme::EMERALD.b(),
                    205,
                ),
            ),
            StrokeKind::Inside,
        );
    }

    // 3. 空画布 Apple Pro 磨砂居中欢迎卡
    if data.item_count == 0 {
        let center = viewport.center();
        let card = Rect::from_center_size(center, vec2(448.0, 188.0));
        let shadow_shape = theme::SHADOW_FLOATING.as_shape(card, CornerRadius::same(16));
        painter.add(shadow_shape);
        theme::paint_glass_card(
            &painter,
            card,
            16,
            theme::BG_GLASS_CARD,
            theme::BORDER_STRONG,
        );

        // 顶部柔和绿底圆角方块 + Board 矢量徽标
        let icon_box = Rect::from_center_size(pos2(center.x, card.top() + 44.0), vec2(42.0, 42.0));
        theme::paint_glass_card(
            &painter,
            icon_box,
            11,
            theme::EMERALD_SOFT,
            theme::EMERALD_BORDER,
        );
        paint_icon(
            &painter,
            Rect::from_center_size(icon_box.center(), vec2(20.0, 20.0)),
            Icon::Board,
            theme::EMERALD_TEXT,
        );

        painter.text(
            pos2(center.x, card.top() + 86.0),
            Align2::CENTER_CENTER,
            "拖入参考图，或按 Ctrl+V 粘贴",
            FontId::proportional(15.0),
            theme::TEXT_PRIMARY,
        );
        painter.text(
            pos2(center.x, card.top() + 112.0),
            Align2::CENTER_CENTER,
            "切换到顶部「浏览」直览本地磁盘",
            FontId::proportional(12.0),
            theme::TEXT_SECONDARY,
        );

        // 底部精致键帽提示行（预测量居中排布）
        let hints = [
            ("Tab", "抽屉"),
            ("Space", "聚焦"),
            ("M", "仿色"),
            ("右键拖拽", "菜单"),
        ];
        let label_font = FontId::proportional(11.0);
        let key_font = FontId::monospace(10.0);
        let mut widths = Vec::with_capacity(hints.len());
        let mut total_w = 0.0_f32;
        let pair_gap = 16.0_f32;
        for (i, &(k, desc)) in hints.iter().enumerate() {
            let kg = painter.layout_no_wrap(k.to_string(), key_font.clone(), theme::TEXT_SECONDARY);
            let kw = (kg.size().x + 10.0).max(18.0);
            let dg =
                painter.layout_no_wrap(desc.to_string(), label_font.clone(), theme::TEXT_MUTED);
            let dw = dg.size().x;
            widths.push((kw, dg));
            total_w += kw + 5.0 + dw;
            if i + 1 < hints.len() {
                total_w += pair_gap;
            }
        }
        let mut x = center.x - total_w * 0.5;
        let row_y = card.bottom() - 32.0;
        for (i, &(k, _)) in hints.iter().enumerate() {
            let (kw, dg) = widths.remove(0);
            let dw = dg.size().x;
            theme::keycap_badge(&painter, pos2(x + kw * 0.5, row_y), k);
            x += kw + 5.0;
            painter.galley(pos2(x, row_y - dg.size().y * 0.5), dg, theme::TEXT_MUTED);
            x += dw;
            if i + 1 < hints.len() {
                x += pair_gap;
            }
        }
    }

    // 4. 透明穿透模式提示条（精致磨砂琥珀微胶囊 + Pin 矢量图标）
    if data.click_through {
        let font = FontId::proportional(11.5);
        let galley = painter.layout_no_wrap(
            "透明穿透已开启 · 按住 Alt 临时接管".to_string(),
            font,
            theme::AMBER,
        );
        let icon_s = 12.5_f32;
        let pill_w = 12.0 + icon_s + 6.0 + galley.size().x + 14.0;
        let badge = Rect::from_center_size(
            pos2(viewport.center().x, viewport.bottom() - 32.0),
            vec2(pill_w, 28.0),
        );
        painter.add(theme::SHADOW_CARD.as_shape(badge, CornerRadius::same(14)));
        theme::paint_glass_card(
            &painter,
            badge,
            14,
            Color32::from_rgba_unmultiplied_const(44, 34, 18, 236),
            Color32::from_rgba_unmultiplied(
                theme::AMBER.r(),
                theme::AMBER.g(),
                theme::AMBER.b(),
                140,
            ),
        );
        let icon_rect = Rect::from_center_size(
            pos2(badge.left() + 12.0 + icon_s * 0.5, badge.center().y),
            vec2(icon_s, icon_s),
        );
        paint_icon(&painter, icon_rect, Icon::Pin, theme::AMBER);
        painter.galley(
            pos2(
                badge.left() + 12.0 + icon_s + 6.0,
                badge.center().y - galley.size().y * 0.5,
            ),
            galley,
            theme::AMBER,
        );
    }
}
