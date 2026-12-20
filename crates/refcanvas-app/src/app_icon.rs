//! RefCanvas Next 专属品牌应用图标（纯 Rust SDF + 超采样抗锯齿渲染）。
//!
//! 视觉语言与顶栏品牌徽标保持一致：
//! - Emerald `#38E38F -> #1FB86E` 渐变 Squircle 底盘（中心约 `#2DD482`）
//! - 外围克制的深炭色微描边（确保深浅任务栏/标题栏均有锐利轮廓）
//! - 顶部 1px 玻璃高光与底部柔和内阴影
//! - 深墨绿 `#08160F` 圆角几何 `R` 字标

/// 窗口图标默认像素尺寸。
pub const WINDOW_ICON_SIZE: u32 = 64;

/// 渲染 `size × size` 的 RGBA8 品牌图标像素缓冲（非预乘 Straight Alpha）。
#[must_use]
pub fn render_brand_icon_rgba(size: u32) -> Vec<u8> {
    let size = size.max(1);
    let mut rgba = vec![0u8; (size as usize) * (size as usize) * 4];
    let samples: u32 = if size <= 64 { 4 } else { 2 };
    let inv_samples = 1.0 / (samples as f32);
    let inv_sample_count = 1.0 / ((samples * samples) as f32);
    let inv_size = 1.0 / (size as f32);
    let px_norm = 2.0 * inv_size;

    for y in 0..size {
        for x in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..samples {
                let fy = (y as f32 + (sy as f32 + 0.5) * inv_samples) * inv_size;
                let ny = fy * 2.0 - 1.0;
                for sx in 0..samples {
                    let fx = (x as f32 + (sx as f32 + 0.5) * inv_samples) * inv_size;
                    let nx = fx * 2.0 - 1.0;
                    let [r, g, b, a] = shade_sample(nx, ny, px_norm);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let out_a = (acc_a * inv_sample_count).clamp(0.0, 1.0);
            let idx = ((y as usize) * (size as usize) + (x as usize)) * 4;
            if out_a > 1e-5 {
                let inv_a = 1.0 / acc_a;
                rgba[idx] = to_u8(acc_r * inv_a);
                rgba[idx + 1] = to_u8(acc_g * inv_a);
                rgba[idx + 2] = to_u8(acc_b * inv_a);
                rgba[idx + 3] = to_u8(out_a);
            }
        }
    }

    rgba
}

/// 生成供 `winit::window::WindowAttributes::with_window_icon` 使用的窗口图标。
#[must_use]
pub fn window_icon() -> Option<winit::window::Icon> {
    let rgba = render_brand_icon_rgba(WINDOW_ICON_SIZE);
    winit::window::Icon::from_rgba(rgba, WINDOW_ICON_SIZE, WINDOW_ICON_SIZE).ok()
}

/// 在归一化坐标 `[-1, 1]²` 上采样单个子像素（返回 Straight RGBA `[0, 1]`）。
fn shade_sample(x: f32, y: f32, px: f32) -> [f32; 4] {
    // 现代 Squircle（圆角方框 SDF，留出 6% 光学边距，平直侧边在小尺寸下更锐利）
    let d_outer = sd_rounded_box(x, y, 0.88, 0.42);
    let aa = (px * 0.52).max(1e-4);
    let outer_alpha = smooth_cov(d_outer, aa);
    if outer_alpha <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // 精致克制的外围深炭描边（避免厚重黑框，保持深浅背景下的清晰轮廓）
    let border_w = 0.022_f32.max(px * 0.80);
    let d_inner = d_outer + border_w;
    let inner_cov = smooth_cov(d_inner, aa);

    // 渐变 Emerald 底盘：#38E38F -> #1FB86E（带柔和上方径向高光与底部微深）
    let t = ((y + 0.88) / 1.76).clamp(0.0, 1.0);
    let mut r = lerp(56.0 / 255.0, 26.0 / 255.0, t);
    let mut g = lerp(227.0 / 255.0, 178.0 / 255.0, t);
    let mut b = lerp(143.0 / 255.0, 105.0 / 255.0, t);

    let rad_dx = x * 0.82;
    let rad_dy = (y + 0.42) * 0.90;
    let rad = (1.0 - (rad_dx * rad_dx + rad_dy * rad_dy) / 1.20).clamp(0.0, 1.0);
    let rad_glow = rad * rad * 0.16;
    r = (r + rad_glow * 0.65).min(1.0);
    g = (g + rad_glow * 0.95).min(1.0);
    b = (b + rad_glow * 0.72).min(1.0);

    // 底部柔和内阴影，增加宝石微立体感
    let bot_shade = ((y - 0.30) / 0.58).clamp(0.0, 1.0);
    let bot_dark = bot_shade * bot_shade * 0.18;
    r *= 1.0 - bot_dark * 1.15;
    g *= 1.0 - bot_dark * 0.85;
    b *= 1.0 - bot_dark * 1.0;

    // 顶部 1px 玻璃高光（呼应顶栏徽标顶部白线）
    let spec_w = 0.018_f32.max(px * 0.85);
    let spec_center = -(border_w + spec_w * 0.65);
    let rim_band = (d_outer - spec_center).abs();
    let top_mask = ((-y - 0.55) / 0.30).clamp(0.0, 1.0);
    let x_fade = (1.0 - (x.abs() / 0.80).powf(2.6)).clamp(0.0, 1.0);
    let spec = smooth_cov(rim_band - spec_w * 0.55, aa) * top_mask * x_fade * 0.52;
    r = lerp(r, 1.0, spec);
    g = lerp(g, 1.0, spec);
    b = lerp(b, 1.0, spec);

    // 深炭绿微描边与 Emerald 内部融合
    let border_r = 12.0 / 255.0;
    let border_g = 34.0 / 255.0;
    let border_b = 24.0 / 255.0;
    r = lerp(border_r, r, inner_cov);
    g = lerp(border_g, g, inner_cov);
    b = lerp(border_b, b, inner_cov);

    // 深墨绿 #08160F 圆角几何 R 字标
    let d_r = sd_letter_r(x, y);
    let r_cov = smooth_cov(d_r, aa);
    let ink_r = 8.0 / 255.0;
    let ink_g = 22.0 / 255.0;
    let ink_b = 15.0 / 255.0;
    r = lerp(r, ink_r, r_cov);
    g = lerp(g, ink_g, r_cov);
    b = lerp(b, ink_b, r_cov);

    [r, g, b, outer_alpha]
}

/// 精确圆角正方形（现代 Squircle）有符号距离函数。
fn sd_rounded_box(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half - radius);
    let qy = y.abs() - (half - radius);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius
}

/// 线段（胶囊）有符号距离函数。
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-8 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt() - radius
}

/// 右半圆弧线（`x >= cx`）有符号距离函数。
fn sd_right_semicircle(px: f32, py: f32, cx: f32, cy: f32, arc_r: f32, stroke_r: f32) -> f32 {
    let dist = if px >= cx {
        let dx = px - cx;
        let dy = py - cy;
        ((dx * dx + dy * dy).sqrt() - arc_r).abs()
    } else {
        let dx = px - cx;
        let d_top = (dx * dx + (py - (cy - arc_r)).powi(2)).sqrt();
        let d_bot = (dx * dx + (py - (cy + arc_r)).powi(2)).sqrt();
        d_top.min(d_bot)
    };
    dist - stroke_r
}

/// 精致圆角几何 `R` 字标 SDF（水平视觉居中）。
fn sd_letter_r(x: f32, y: f32) -> f32 {
    let x_left = -0.275_f32;
    let y_top = -0.395_f32;
    let y_mid = 0.025_f32;
    let y_bot = 0.395_f32;
    let cx = 0.065_f32;
    let cy = (y_top + y_mid) * 0.5;
    let arc_r = (y_mid - y_top) * 0.5;
    let stroke_r = 0.090_f32;

    let d_stem = sd_segment(x, y, x_left, y_top, x_left, y_bot, stroke_r);
    let d_top = sd_segment(x, y, x_left, y_top, cx, y_top, stroke_r);
    let d_mid = sd_segment(x, y, x_left, y_mid, cx, y_mid, stroke_r);
    let d_arc = sd_right_semicircle(x, y, cx, cy, arc_r, stroke_r);
    let d_leg = sd_segment(x, y, 0.015, y_mid + 0.010, 0.275, y_bot, stroke_r);

    d_stem.min(d_top).min(d_mid).min(d_arc).min(d_leg)
}

#[inline]
fn smooth_cov(dist: f32, aa: f32) -> f32 {
    let t = (0.5 - dist / (2.0 * aa)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_at(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * size + x) * 4) as usize;
        [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
    }

    #[test]
    fn brand_icon_geometry_and_palette() {
        let size = 64;
        let rgba = render_brand_icon_rgba(size);
        assert_eq!(rgba.len(), (size * size * 4) as usize);

        // 四角应完全透明（Squircle 圆角）
        assert_eq!(pixel_at(&rgba, size, 0, 0)[3], 0);
        assert_eq!(pixel_at(&rgba, size, size - 1, 0)[3], 0);
        assert_eq!(pixel_at(&rgba, size, 0, size - 1)[3], 0);
        assert_eq!(pixel_at(&rgba, size, size - 1, size - 1)[3], 0);

        // 中心区域必须完全不透明
        assert_eq!(pixel_at(&rgba, size, size / 2, size / 2)[3], 255);

        let mut emerald_pixels = 0_usize;
        let mut dark_r_pixels = 0_usize;
        for chunk in rgba.chunks_exact(4) {
            if chunk[3] < 240 {
                continue;
            }
            if chunk[1] > 170 && chunk[1] > chunk[0].saturating_add(60) {
                emerald_pixels += 1;
            }
            if chunk[0] < 25 && chunk[1] < 40 && chunk[2] < 30 {
                dark_r_pixels += 1;
            }
        }

        assert!(
            emerald_pixels > 1000,
            "expected plenty of Emerald pixels, got {emerald_pixels}"
        );
        assert!(
            dark_r_pixels > 150,
            "expected crisp dark R glyph pixels, got {dark_r_pixels}"
        );
    }

    #[test]
    fn window_icon_constructs_cleanly() {
        assert!(window_icon().is_some());
    }
}
