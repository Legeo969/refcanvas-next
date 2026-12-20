//! 像素放大镜吸色（按住 `S`）：在光标旁渲染局部像素网格放大镜，实时显示
//! sRGB / Hex / 线性浮点值，单击复制色值（M4-T1）。
//!
//! 采样与色值换算是纯函数（[`magnifier_source_rect`] / [`sample_grid`] /
//! [`color_readout`]），`egui` 只负责把网格画出来；采样结果同步写进冻结契约
//! [`PixelPickerSample`]，供渲染层定位放大镜。

use refcanvas_core::PixelPickerSample;

/// 放大镜默认采样半径（以光标像素为中心的半边长，单位：源图像素）。
pub const MAGNIFIER_RADIUS: u32 = 5;

/// 色值读数（Hex / sRGB / 线性浮点）。
#[derive(Debug, Clone, PartialEq)]
pub struct ColorReadout {
    /// `#RRGGBB`（大写十六进制）。
    pub hex: String,
    /// sRGB 8 位通道。
    pub srgb: [u8; 3],
    /// 线性浮点通道（`0.0`–`1.0`，sRGB EOTF 反变换）。
    pub linear: [f32; 3],
    /// alpha（8 位）。
    pub alpha: u8,
}

/// sRGB 8 位通道转线性浮点（标准 sRGB EOTF）。
pub fn srgb_to_linear(channel: u8) -> f32 {
    let value = channel as f32 / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// 线性浮点转 sRGB 8 位通道（标准 sRGB OETF，带夹紧）。
pub fn linear_to_srgb(linear: f32) -> u8 {
    let value = linear.clamp(0.0, 1.0);
    let encoded = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round().clamp(0.0, 255.0) as u8
}

/// RGBA8 转 `#RRGGBB` 大写十六进制字符串。
pub fn rgba_to_hex(rgba: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2])
}

/// 计算一个像素的完整色值读数。
pub fn color_readout(rgba: [u8; 4]) -> ColorReadout {
    ColorReadout {
        hex: rgba_to_hex(rgba),
        srgb: [rgba[0], rgba[1], rgba[2]],
        linear: [
            srgb_to_linear(rgba[0]),
            srgb_to_linear(rgba[1]),
            srgb_to_linear(rgba[2]),
        ],
        alpha: rgba[3],
    }
}

/// 放大镜采样矩形 `[x, y, width, height]`（源图像素坐标），自动夹紧到图像边界。
pub fn magnifier_source_rect(pixel: [i64; 2], radius: u32, size: [u32; 2]) -> [u32; 4] {
    let width = size[0].max(1);
    let height = size[1].max(1);
    let side = radius.max(1) * 2 + 1;
    let max_x = width.saturating_sub(side) as i64;
    let max_y = height.saturating_sub(side) as i64;
    let x = (pixel[0] - radius as i64).clamp(0, max_x.max(0)) as u32;
    let y = (pixel[1] - radius as i64).clamp(0, max_y.max(0)) as u32;
    [x, y, side.min(width), side.min(height)]
}

/// 从 RGBA8 像素缓冲中取出采样矩形内的像素（越界像素填透明黑）。
pub fn sample_grid(pixels: &[u8], size: [u32; 2], rect: [u32; 4]) -> Vec<[u8; 4]> {
    let mut grid = Vec::with_capacity((rect[2] * rect[3]) as usize);
    for row in 0..rect[3] {
        for col in 0..rect[2] {
            let x = rect[0] + col;
            let y = rect[1] + row;
            if x >= size[0] || y >= size[1] {
                grid.push([0, 0, 0, 0]);
                continue;
            }
            let index = ((y * size[0] + x) * 4) as usize;
            match pixels.get(index..index + 4) {
                Some(chunk) => grid.push([chunk[0], chunk[1], chunk[2], chunk[3]]),
                None => grid.push([0, 0, 0, 0]),
            }
        }
    }
    grid
}

/// 一帧放大镜视图（由应用层在像素缓冲上采样后交给 UI 绘制）。
#[derive(Debug, Clone, PartialEq)]
pub struct MagnifierView {
    /// 光标屏幕坐标（逻辑像素）。
    pub cursor_screen: [f32; 2],
    /// 光标对应的世界坐标。
    pub cursor_world: [f32; 2],
    /// 采样矩形 `[x, y, width, height]`（源图像素坐标）。
    pub source_rect: [u32; 4],
    /// 采样到的像素网格（行优先）。
    pub grid: Vec<[u8; 4]>,
    /// 网格边长（每行像素数）。
    pub grid_side: u32,
    /// 中心像素的色值读数。
    pub readout: ColorReadout,
}

/// 采样生成放大镜视图；光标落在图像外时返回 `None`。
pub fn build_view(
    pixels: &[u8],
    size: [u32; 2],
    pixel: [i64; 2],
    radius: u32,
    cursor_screen: [f32; 2],
    cursor_world: [f32; 2],
) -> Option<MagnifierView> {
    if size[0] == 0 || size[1] == 0 {
        return None;
    }
    if pixel[0] < 0
        || pixel[1] < 0
        || pixel[0] >= i64::from(size[0])
        || pixel[1] >= i64::from(size[1])
    {
        return None;
    }
    let rect = magnifier_source_rect(pixel, radius, size);
    let grid = sample_grid(pixels, size, rect);
    let center_index =
        ((pixel[1] as u32 - rect[1]) * rect[2] + (pixel[0] as u32 - rect[0])) as usize;
    let center = grid.get(center_index).copied().unwrap_or([0, 0, 0, 0]);
    Some(MagnifierView {
        cursor_screen,
        cursor_world,
        source_rect: rect,
        grid,
        grid_side: rect[2],
        readout: color_readout(center),
    })
}

/// 转成冻结契约里的像素吸色采样描述。
pub fn to_picker_sample(view: &MagnifierView) -> PixelPickerSample {
    PixelPickerSample {
        cursor_screen: view.cursor_screen,
        cursor_world: view.cursor_world,
        source_rect: view.source_rect,
    }
}

/// 用 `egui` 在光标旁绘制 Apple 磨砂像素网格放大镜与色值读数。
pub fn paint_magnifier(ui: &egui::Ui, view: &MagnifierView, cell: f32) {
    let side_u = view.grid_side.max(1);
    let side = side_u as f32;
    let grid_size = side * cell;
    let pad = 8.0_f32;
    let footer_h = 56.0_f32;
    let card_w = (grid_size + pad * 2.0).max(182.0);
    let card_h = grid_size + pad * 2.0 + footer_h;

    let anchor = egui::pos2(view.cursor_screen[0] + 20.0, view.cursor_screen[1] + 20.0);
    let card = egui::Rect::from_min_size(anchor, egui::vec2(card_w, card_h));
    let painter = ui.painter();

    // 柔和悬浮阴影 + 圆角 12 Apple 磨砂卡片
    painter.add(crate::theme::SHADOW_FLOATING.as_shape(card, egui::CornerRadius::same(12)));
    crate::theme::paint_glass_card(
        painter,
        card,
        12,
        crate::theme::BG_GLASS_CARD,
        crate::theme::BORDER_STRONG,
    );

    // 居中的圆角裁切像素网格区
    let grid_x = card.center().x - grid_size * 0.5;
    let grid_y = card.top() + pad;
    let grid_rect =
        egui::Rect::from_min_size(egui::pos2(grid_x, grid_y), egui::vec2(grid_size, grid_size));
    let grid_cr = egui::CornerRadius::same(7);
    painter.rect_filled(grid_rect, grid_cr, crate::theme::BG_CARD_WELL);

    let center_col = side_u / 2;
    let center_row = side_u / 2;
    let grid_painter = painter.with_clip_rect(grid_rect);
    for (index, pixel) in view.grid.iter().enumerate() {
        let col = index as u32 % side_u;
        let row = index as u32 / side_u;
        let min = egui::pos2(grid_x + col as f32 * cell, grid_y + row as f32 * cell);
        let cell_rect = egui::Rect::from_min_size(min, egui::vec2(cell, cell));
        grid_painter.rect_filled(
            cell_rect,
            0.0,
            egui::Color32::from_rgba_unmultiplied(pixel[0], pixel[1], pixel[2], pixel[3]),
        );
        grid_painter.rect_stroke(
            cell_rect,
            0.0,
            egui::Stroke::new(0.75, egui::Color32::from_rgba_unmultiplied(0, 0, 0, 52)),
            egui::StrokeKind::Inside,
        );
    }

    // 网格外圈细描边
    painter.rect_stroke(
        grid_rect,
        grid_cr,
        egui::Stroke::new(1.0, crate::theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );

    // 中心像素 crisp EMERALD + 白色双层定位准星框
    let target_cell = egui::Rect::from_min_size(
        egui::pos2(
            grid_x + center_col as f32 * cell,
            grid_y + center_row as f32 * cell,
        ),
        egui::vec2(cell, cell),
    );
    painter.rect_stroke(
        target_cell.expand(1.0),
        egui::CornerRadius::same(2),
        egui::Stroke::new(1.5, crate::theme::EMERALD),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(
        target_cell,
        egui::CornerRadius::same(1),
        egui::Stroke::new(1.0, egui::Color32::WHITE),
        egui::StrokeKind::Inside,
    );

    // 底部读数区：左侧圆形当前采样色块 + 右侧等宽 HEX / sRGB / Linear
    let footer_top = grid_rect.bottom() + 8.0;
    let swatch_r = 14.0_f32;
    let swatch_c = egui::pos2(card.left() + pad + swatch_r + 2.0, footer_top + 22.0);
    let sample_col = egui::Color32::from_rgb(
        view.readout.srgb[0],
        view.readout.srgb[1],
        view.readout.srgb[2],
    );
    painter.circle_filled(swatch_c, swatch_r, sample_col);
    painter.circle_stroke(
        swatch_c,
        swatch_r,
        egui::Stroke::new(1.5, crate::theme::BORDER_HIGHLIGHT),
    );

    let text_x = swatch_c.x + swatch_r + 10.0;
    painter.text(
        egui::pos2(text_x, footer_top),
        egui::Align2::LEFT_TOP,
        format!("{} · 复制", view.readout.hex),
        egui::FontId::monospace(11.5),
        crate::theme::TEXT_PRIMARY,
    );
    painter.text(
        egui::pos2(text_x, footer_top + 16.0),
        egui::Align2::LEFT_TOP,
        format!(
            "sRGB  {}, {}, {}",
            view.readout.srgb[0], view.readout.srgb[1], view.readout.srgb[2]
        ),
        egui::FontId::monospace(10.0),
        crate::theme::TEXT_SECONDARY,
    );
    painter.text(
        egui::pos2(text_x, footer_top + 31.0),
        egui::Align2::LEFT_TOP,
        format!(
            "Lin   {:.2}, {:.2}, {:.2}",
            view.readout.linear[0], view.readout.linear[1], view.readout.linear[2]
        ),
        egui::FontId::monospace(10.0),
        crate::theme::TEXT_MUTED,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_linear_roundtrip_is_stable() {
        for channel in [0_u8, 1, 12, 64, 128, 200, 254, 255] {
            let linear = srgb_to_linear(channel);
            let back = linear_to_srgb(linear);
            assert!(
                back.abs_diff(channel) <= 1,
                "channel {channel} → {linear} → {back}"
            );
        }
        assert!((srgb_to_linear(0) - 0.0).abs() < 1.0e-6);
        assert!((srgb_to_linear(255) - 1.0).abs() < 1.0e-6);
        assert_eq!(linear_to_srgb(-1.0), 0);
        assert_eq!(linear_to_srgb(9.0), 255);
    }

    #[test]
    fn hex_and_readout_report_all_formats() {
        assert_eq!(rgba_to_hex([0, 15, 255, 255]), "#000FFF");
        let readout = color_readout([255, 0, 128, 200]);
        assert_eq!(readout.hex, "#FF0080");
        assert_eq!(readout.srgb, [255, 0, 128]);
        assert_eq!(readout.alpha, 200);
        assert!((readout.linear[0] - 1.0).abs() < 1.0e-6);
        assert!((readout.linear[1] - 0.0).abs() < 1.0e-6);
        assert!(readout.linear[2] > 0.2 && readout.linear[2] < 0.3);
    }

    #[test]
    fn source_rect_is_clamped_to_image_bounds() {
        // 半径 1 → 3×3 采样框；光标在左上角时框被推到 (0,0)。
        assert_eq!(magnifier_source_rect([0, 0], 1, [100, 80]), [0, 0, 3, 3]);
        // 光标在右下角时框被推回边界内。
        assert_eq!(
            magnifier_source_rect([99, 79], 1, [100, 80]),
            [97, 77, 3, 3]
        );
        // 图像比采样框还小时按图像尺寸截断。
        assert_eq!(magnifier_source_rect([0, 0], 5, [4, 2]), [0, 0, 4, 2]);
        assert_eq!(magnifier_source_rect([10, 10], 2, [1, 1]), [0, 0, 1, 1]);
    }

    #[test]
    fn sample_grid_reads_rows_and_fills_out_of_bounds() {
        // 2×2 图像：红、绿 / 蓝、白。
        let pixels = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let grid = sample_grid(&pixels, [2, 2], [0, 0, 2, 2]);
        assert_eq!(
            grid,
            vec![
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255, 255, 255, 255]
            ]
        );
        // 越界部分补透明黑。
        let grid = sample_grid(&pixels, [2, 2], [1, 1, 2, 2]);
        assert_eq!(grid[0], [255, 255, 255, 255]);
        assert_eq!(grid[3], [0, 0, 0, 0]);
    }

    #[test]
    fn build_view_reports_center_pixel_and_picker_sample() {
        let pixels = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let view =
            build_view(&pixels, [2, 2], [1, 0], 1, [640.0, 360.0], [12.5, -4.0]).expect("view");
        assert_eq!(view.readout.hex, "#00FF00", "中心像素是右上角的绿");
        assert_eq!(view.source_rect, [0, 0, 2, 2], "图像小于采样框时被截断");
        assert_eq!(view.grid_side, 2);
        assert_eq!(view.grid.len(), 4);

        let sample = to_picker_sample(&view);
        assert_eq!(sample.cursor_screen, [640.0, 360.0]);
        assert_eq!(sample.cursor_world, [12.5, -4.0]);
        assert_eq!(sample.source_rect, [0, 0, 2, 2]);
    }

    #[test]
    fn build_view_rejects_out_of_image_cursor() {
        let pixels = vec![0_u8; 16];
        assert!(build_view(&pixels, [2, 2], [-1, 0], 1, [0.0, 0.0], [0.0, 0.0]).is_none());
        assert!(build_view(&pixels, [2, 2], [2, 0], 1, [0.0, 0.0], [0.0, 0.0]).is_none());
        assert!(build_view(&pixels, [0, 0], [0, 0], 1, [0.0, 0.0], [0.0, 0.0]).is_none());
    }
}
