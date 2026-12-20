//! 纯 Rust 参数化矢量图标绘制器（零外部图标字体依赖，任意 DPI 下锐利如 SF Symbols）。
//!
//! 彻底取代所有可能缺字的 Unicode 符号（`▾`/`▸`/`★`/`☆` 等）和 emoji，消除界面上的 `□` 缺字方块。

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use egui::epaint::{Mesh, PathShape};
use egui::{
    Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2, pos2,
    vec2,
};

use crate::theme;

/// 应用内置的矢量图标清单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// 浏览（四格网格）
    Browse,
    /// 参考板（错落双参考图画板）
    Board,
    /// 仿色（三原色重叠圆）
    ColorMatch,
    /// 粘贴截图（相机框）
    Camera,
    /// 侧边栏切换
    SidebarToggle,
    /// 透明穿透图钉（斜 45°）
    Pin,
    /// 新建 / 放大加号
    Plus,
    /// 缩小减号
    Minus,
    /// 最小化
    WinMin,
    /// 最大化
    WinMax,
    /// 关闭
    WinClose,
    /// 磁盘驱动器
    Drive,
    /// 文件夹（分层立体）
    Folder,
    /// 收藏星标（空心）
    Star,
    /// 收藏星标（实心）
    StarFilled,
    /// 回收站
    Trash,
    /// 展开箭头（向下）
    ChevronDown,
    /// 收起箭头（向右）
    ChevronRight,
    /// 返回上一级目录（左箭头）
    Back,
    /// 前进（右箭头）
    Forward,
    /// 上一层目录（上箭头）
    Up,
    /// 刷新
    Refresh,
    /// 搜索放大镜
    Search,
    /// 发送到参考板
    SendToBoard,
    /// 复制
    Copy,
    /// 选择光标
    Cursor,
    /// 裁切
    Crop,
    /// 吸色滴管
    Pipette,
    /// 便签
    Note,
    /// 水平对齐排列
    AlignRow,
    /// 自适应视口
    FitView,
    /// 勾选
    Check,
    // ── 媒体控制 ──────────────────────────────────────────────────────────────
    /// 播放
    Play,
    /// 暂停
    Pause,
    /// 音量（高）
    VolumeHigh,
    /// 静音
    VolumeMute,
    /// 快退（-5s）
    Rewind,
    /// 快进（+5s）
    FastForward,
    /// 上一曲
    SkipPrev,
    /// 下一曲
    SkipNext,
    /// 循环播放
    Repeat,
    /// 全屏预览
    Fullscreen,
    /// 退出全屏
    ExitFullscreen,
    // ── 参考板操作 ────────────────────────────────────────────────────────────
    /// 撤销
    Undo,
    /// 重做
    Redo,
    /// 顺时针旋转 90°
    RotateCw,
    /// 置于顶层
    BringFront,
    /// 保存
    Save,
    /// Quick Look 快速预览
    Eye,
    // ── 3D 与视口 ─────────────────────────────────────────────────────────────
    /// 透视 / 参考网格
    Grid,
    /// 线框模式
    Wireframe,
    /// 展开大视口
    Expand,
    /// 收窄视口
    Collapse,
    // ── 媒体类型占位 ──────────────────────────────────────────────────────────
    /// 图片
    Image,
    /// 视频
    Video,
    /// 音频波形
    Audio,
    /// 3D 等距立方体
    Model3D,
    /// PDF 折角文档
    Pdf,
    // ── 通用操作 ──────────────────────────────────────────────────────────────
    /// 外部打开 / 在资源管理器中定位
    ExternalLink,
    /// 恢复
    Restore,
    /// 一键拟合 / 仿色星芒
    Sparkles,
    /// 精致小叉（清空/关闭标签）
    CloseSmall,
    // ── 阶段 1B 增强操作 ──────────────────────────────────────────────────────
    /// 设置齿轮（6 齿 + 中心圆孔）
    Settings,
    /// 画布灰度测明度（半实心半空心对比圆）
    Grayscale,
    /// 闭合挂锁
    Lock,
    /// 打开挂锁
    Unlock,
    /// 左对齐（竖基准线 + 双不等长横条）
    AlignLeft,
    /// 顶对齐（横基准线 + 双不等高竖条）
    AlignTop,
    /// 导出（托盘 + 向上箭头）
    Export,
    /// 新建文件夹（文件夹 + 小加号）
    FolderPlus,
    /// 重命名（斜铅笔）
    Rename,
    /// 图层 / 子目录展平（双层菱形堆叠）
    Layers,
}

#[inline]
fn with_alpha(color: Color32, factor: f32) -> Color32 {
    let a = ((color.a() as f32) * factor).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

#[inline]
fn blend_white(color: Color32, amount: f32) -> Color32 {
    let t = amount.clamp(0.0, 1.0);
    let mix = |c: u8| {
        ((c as f32) + (255.0 - c as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(color.r()), mix(color.g()), mix(color.b()), color.a())
}

#[inline]
fn blend_dark(color: Color32, factor: f32) -> Color32 {
    let f = factor.clamp(0.0, 1.0);
    let scale = |c: u8| ((c as f32) * f).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(
        scale(color.r()),
        scale(color.g()),
        scale(color.b()),
        color.a(),
    )
}

fn arc_points(center: Pos2, radius: f32, start: f32, end: f32, segments: usize) -> Vec<Pos2> {
    let n = segments.max(2);
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let a = start + (end - start) * t;
        pts.push(pos2(
            center.x + a.cos() * radius,
            center.y + a.sin() * radius,
        ));
    }
    pts
}

fn draw_arrowhead(painter: &egui::Painter, tip: Pos2, dir_angle: f32, arm: f32, stroke: Stroke) {
    let spread = 0.62_f32;
    let a1 = dir_angle + PI - spread;
    let a2 = dir_angle + PI + spread;
    let p1 = pos2(tip.x + a1.cos() * arm, tip.y + a1.sin() * arm);
    let p2 = pos2(tip.x + a2.cos() * arm, tip.y + a2.sin() * arm);
    painter.add(Shape::line(vec![p1, tip, p2], stroke));
}

fn star_points(center: Pos2, outer_r: f32, inner_r: f32) -> [Pos2; 10] {
    let mut pts = [Pos2::ZERO; 10];
    for (i, slot) in pts.iter_mut().enumerate() {
        let angle = -FRAC_PI_2 + (i as f32) * PI / 5.0;
        let r = if i % 2 == 0 { outer_r } else { inner_r };
        *slot = pos2(center.x + angle.cos() * r, center.y + angle.sin() * r);
    }
    pts
}

fn fill_four_point_sparkle(painter: &egui::Painter, c: Pos2, r: f32, color: Color32) {
    let waist = r * 0.24;
    let pts = [
        pos2(c.x, c.y - r),
        pos2(c.x + waist, c.y - waist),
        pos2(c.x + r, c.y),
        pos2(c.x + waist, c.y + waist),
        pos2(c.x, c.y + r),
        pos2(c.x - waist, c.y + waist),
        pos2(c.x - r, c.y),
        pos2(c.x - waist, c.y - waist),
    ];
    let mut mesh = Mesh::default();
    mesh.colored_vertex(c, color);
    for &p in &pts {
        mesh.colored_vertex(p, color);
    }
    for i in 0..8_u32 {
        let next = (i + 1) % 8;
        mesh.add_triangle(0, i + 1, next + 1);
    }
    painter.add(Shape::mesh(mesh));
}

fn paint_speaker_body(painter: &egui::Painter, c: Pos2, s: f32, color: Color32, stroke: Stroke) {
    let body = vec![
        pos2(c.x - s * 0.72, c.y - s * 0.26),
        pos2(c.x - s * 0.36, c.y - s * 0.26),
        pos2(c.x + s * 0.04, c.y - s * 0.62),
        pos2(c.x + s * 0.04, c.y + s * 0.62),
        pos2(c.x - s * 0.36, c.y + s * 0.26),
        pos2(c.x - s * 0.72, c.y + s * 0.26),
    ];
    painter.add(Shape::convex_polygon(
        body.clone(),
        with_alpha(color, 0.22),
        Stroke::NONE,
    ));
    painter.add(Shape::Path(PathShape::closed_line(body, stroke)));
}

/// 在指定矩形内以纯矢量绘制图标（自动居中并按 16px 基准缩放）。
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new((s * 0.19).clamp(1.15, 1.75), color);
    let thin = Stroke::new((s * 0.145).clamp(1.0, 1.35), color);

    match icon {
        Icon::Browse => {
            let g = s * 0.14;
            let b = s * 0.66;
            let cr = CornerRadius::same(2);
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let x0 = if dx < 0.0 { c.x - g - b } else { c.x + g };
                let y0 = if dy < 0.0 { c.y - g - b } else { c.y + g };
                let r = Rect::from_min_size(pos2(x0, y0), vec2(b, b));
                painter.rect_filled(r, cr, with_alpha(color, 0.14));
                painter.rect_stroke(r, cr, stroke, StrokeKind::Inside);
            }
        }
        Icon::Board => {
            let outer = Rect::from_center_size(c, vec2(s * 1.78, s * 1.48));
            painter.rect_filled(outer, CornerRadius::same(3), with_alpha(color, 0.08));
            painter.rect_stroke(outer, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 左侧竖向参考图小卡片
            let left_card = Rect::from_min_size(
                pos2(outer.left() + s * 0.24, outer.top() + s * 0.26),
                vec2(s * 0.58, s * 0.86),
            );
            painter.rect_filled(left_card, CornerRadius::same(2), with_alpha(color, 0.30));
            painter.rect_stroke(left_card, CornerRadius::same(2), thin, StrokeKind::Inside);
            // 右上横向参考图小卡片
            let top_right = Rect::from_min_size(
                pos2(outer.left() + s * 0.96, outer.top() + s * 0.24),
                vec2(s * 0.58, s * 0.42),
            );
            painter.rect_filled(top_right, CornerRadius::same(2), with_alpha(color, 0.52));
            // 右下错落小卡片
            let bottom_right = Rect::from_min_size(
                pos2(outer.left() + s * 0.96, outer.top() + s * 0.78),
                vec2(s * 0.58, s * 0.46),
            );
            painter.rect_stroke(
                bottom_right,
                CornerRadius::same(2),
                Stroke::new(thin.width, with_alpha(color, 0.82)),
                StrokeKind::Inside,
            );
        }
        Icon::ColorMatch => {
            let r = s * 0.46;
            let p_top = pos2(c.x, c.y - s * 0.28);
            let p_left = pos2(c.x - s * 0.30, c.y + s * 0.24);
            let p_right = pos2(c.x + s * 0.30, c.y + s * 0.24);
            painter.circle_filled(p_top, r, with_alpha(color, 0.14));
            painter.circle_filled(p_left, r, with_alpha(color, 0.14));
            painter.circle_filled(p_right, r, with_alpha(color, 0.14));
            painter.circle_stroke(p_top, r, thin);
            painter.circle_stroke(p_left, r, thin);
            painter.circle_stroke(p_right, r, thin);
        }
        Icon::Camera => {
            let body = Rect::from_center_size(pos2(c.x, c.y + s * 0.14), vec2(s * 1.76, s * 1.18));
            painter.rect_filled(body, CornerRadius::same(3), with_alpha(color, 0.10));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 顶部圆润梯形取景器
            let hump = vec![
                pos2(c.x - s * 0.38, body.top() + 0.5),
                pos2(c.x - s * 0.22, body.top() - s * 0.28),
                pos2(c.x + s * 0.22, body.top() - s * 0.28),
                pos2(c.x + s * 0.38, body.top() + 0.5),
            ];
            painter.add(Shape::line(hump, thin));
            // 居中镜头环 + 内部核心
            painter.circle_stroke(body.center(), s * 0.33, stroke);
            painter.circle_filled(body.center(), s * 0.11, with_alpha(color, 0.55));
            // 闪光指示点
            painter.circle_filled(
                pos2(body.right() - s * 0.28, body.top() + s * 0.26),
                (s * 0.08).max(0.9),
                color,
            );
        }
        Icon::SidebarToggle => {
            let outer = Rect::from_center_size(c, vec2(s * 1.74, s * 1.38));
            painter.rect_stroke(outer, CornerRadius::same(3), stroke, StrokeKind::Inside);
            let div_x = outer.left() + outer.width() * 0.35;
            let side = Rect::from_min_max(outer.min, pos2(div_x, outer.bottom()));
            painter.rect_filled(
                side,
                CornerRadius {
                    nw: 3,
                    sw: 3,
                    ne: 0,
                    se: 0,
                },
                with_alpha(color, 0.20),
            );
            painter.line_segment(
                [pos2(div_x, outer.top()), pos2(div_x, outer.bottom())],
                thin,
            );
            // 两条微型导航占位线
            for dy in [-0.24_f32, 0.12_f32] {
                painter.line_segment(
                    [
                        pos2(outer.left() + s * 0.18, c.y + s * dy),
                        pos2(div_x - s * 0.14, c.y + s * dy),
                    ],
                    Stroke::new(thin.width, with_alpha(color, 0.85)),
                );
            }
        }
        Icon::Pin => {
            // 斜 45° 精致图钉（钉针指向左下）
            let cap_center = pos2(c.x + s * 0.34, c.y - s * 0.34);
            // 倾斜尾帽
            painter.line_segment(
                [
                    pos2(cap_center.x - s * 0.32, cap_center.y - s * 0.32),
                    pos2(cap_center.x + s * 0.32, cap_center.y + s * 0.32),
                ],
                Stroke::new((stroke.width * 1.25).min(2.2), color),
            );
            // 图钉倾斜机身（填充梯形）
            let body = vec![
                pos2(c.x + s * 0.10, c.y - s * 0.44),
                pos2(c.x + s * 0.44, c.y - s * 0.10),
                pos2(c.x + s * 0.18, c.y + s * 0.32),
                pos2(c.x - s * 0.32, c.y - s * 0.18),
            ];
            painter.add(Shape::convex_polygon(
                body.clone(),
                with_alpha(color, 0.28),
                Stroke::NONE,
            ));
            painter.add(Shape::Path(PathShape::closed_line(body, thin)));
            // 钉盘横沿
            painter.line_segment(
                [
                    pos2(c.x - s * 0.42, c.y - s * 0.28),
                    pos2(c.x + s * 0.28, c.y + s * 0.42),
                ],
                stroke,
            );
            // 尖锐钉针
            painter.line_segment(
                [
                    pos2(c.x - s * 0.08, c.y + s * 0.08),
                    pos2(c.x - s * 0.68, c.y + s * 0.68),
                ],
                stroke,
            );
        }
        Icon::Plus => {
            let r = s * 0.66;
            painter.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], stroke);
            painter.line_segment([pos2(c.x, c.y - r), pos2(c.x, c.y + r)], stroke);
        }
        Icon::Minus => {
            let r = s * 0.66;
            painter.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], stroke);
        }
        Icon::WinMin => {
            let r = s * 0.62;
            painter.line_segment(
                [pos2(c.x - r, c.y + s * 0.14), pos2(c.x + r, c.y + s * 0.14)],
                thin,
            );
        }
        Icon::WinMax => {
            let box_r = Rect::from_center_size(c, vec2(s * 1.24, s * 1.24));
            painter.rect_stroke(box_r, CornerRadius::same(2), thin, StrokeKind::Inside);
        }
        Icon::WinClose => {
            let r = s * 0.54;
            painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], stroke);
            painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], stroke);
        }
        Icon::Drive => {
            // macOS 质感硬盘机身：上倾顶壳 + 前面板圆角矩形 + 底部读取槽 + 状态灯
            let body = Rect::from_center_size(pos2(c.x, c.y + s * 0.22), vec2(s * 1.72, s * 0.80));
            let top_shell = vec![
                pos2(body.left() + s * 0.10, body.top() + 0.5),
                pos2(body.left() + s * 0.34, body.top() - s * 0.50),
                pos2(body.right() - s * 0.34, body.top() - s * 0.50),
                pos2(body.right() - s * 0.10, body.top() + 0.5),
            ];
            painter.add(Shape::convex_polygon(
                top_shell.clone(),
                with_alpha(color, 0.14),
                Stroke::NONE,
            ));
            painter.add(Shape::line(top_shell, thin));
            painter.rect_filled(body, CornerRadius::same(3), with_alpha(color, 0.20));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 左侧读取槽线
            painter.line_segment(
                [
                    pos2(body.left() + s * 0.26, body.center().y),
                    pos2(body.right() - s * 0.62, body.center().y),
                ],
                Stroke::new(thin.width, with_alpha(color, 0.72)),
            );
            // 右侧状态 LED 圆点
            painter.circle_filled(
                pos2(body.right() - s * 0.30, body.center().y),
                (s * 0.11).max(1.1),
                color,
            );
        }
        Icon::Folder => {
            // 分层圆角文件夹：深色背板 + 顶部标签 + 明亮前景主片 + 顶部 1px 微高光
            let back = Rect::from_center_size(pos2(c.x, c.y + s * 0.04), vec2(s * 1.72, s * 1.20));
            let tab = Rect::from_min_size(
                pos2(back.left(), back.top() - s * 0.24),
                vec2(s * 0.74, s * 0.42),
            );
            let back_col = blend_dark(color, 0.72);
            painter.rect_filled(tab, CornerRadius::same(2), back_col);
            painter.rect_filled(back, CornerRadius::same(3), back_col);

            let front = Rect::from_min_max(
                pos2(back.left(), back.top() + s * 0.20),
                pos2(back.right(), back.bottom() + s * 0.14),
            );
            painter.rect_filled(front, CornerRadius::same(3), color);
            // 前景顶部柔和微亮高光边
            let highlight = blend_white(color, 0.36);
            painter.line_segment(
                [
                    pos2(front.left() + s * 0.22, front.top() + 0.75),
                    pos2(front.right() - s * 0.22, front.top() + 0.75),
                ],
                Stroke::new(1.0, with_alpha(highlight, 0.85)),
            );
        }
        Icon::Star | Icon::StarFilled => {
            let pts = star_points(pos2(c.x, c.y + s * 0.03), s * 0.84, s * 0.36);
            if matches!(icon, Icon::StarFilled) {
                // 使用围绕中心的 10 三角扇形剖分，彻底消除凹多边形被错误填成五边形的问题
                let star_c = pos2(c.x, c.y + s * 0.03);
                let mut mesh = Mesh::default();
                mesh.colored_vertex(star_c, color);
                for p in pts {
                    mesh.colored_vertex(p, color);
                }
                for i in 0..10_u32 {
                    let next = (i + 1) % 10;
                    mesh.add_triangle(0, i + 1, next + 1);
                }
                painter.add(Shape::mesh(mesh));
            } else {
                painter.add(Shape::Path(PathShape::closed_line(pts.to_vec(), thin)));
            }
        }
        Icon::Trash => {
            // 顶部盖柄与桶盖
            let handle = Rect::from_min_max(
                pos2(c.x - s * 0.26, c.y - s * 0.78),
                pos2(c.x + s * 0.26, c.y - s * 0.46),
            );
            painter.rect_stroke(
                handle,
                CornerRadius {
                    nw: 2,
                    ne: 2,
                    sw: 0,
                    se: 0,
                },
                thin,
                StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    pos2(c.x - s * 0.72, c.y - s * 0.46),
                    pos2(c.x + s * 0.72, c.y - s * 0.46),
                ],
                stroke,
            );
            let can = Rect::from_min_max(
                pos2(c.x - s * 0.52, c.y - s * 0.44),
                pos2(c.x + s * 0.52, c.y + s * 0.78),
            );
            painter.rect_filled(can, CornerRadius::same(2), with_alpha(color, 0.10));
            painter.rect_stroke(can, CornerRadius::same(2), thin, StrokeKind::Inside);
            for dx in [-0.18_f32, 0.18_f32] {
                painter.line_segment(
                    [
                        pos2(c.x + s * dx, c.y - s * 0.16),
                        pos2(c.x + s * dx, c.y + s * 0.50),
                    ],
                    Stroke::new(thin.width, with_alpha(color, 0.85)),
                );
            }
        }
        Icon::ChevronDown => {
            let pts = vec![
                pos2(c.x - s * 0.50, c.y - s * 0.20),
                pos2(c.x, c.y + s * 0.30),
                pos2(c.x + s * 0.50, c.y - s * 0.20),
            ];
            painter.add(Shape::line(pts, stroke));
        }
        Icon::ChevronRight => {
            let pts = vec![
                pos2(c.x - s * 0.20, c.y - s * 0.50),
                pos2(c.x + s * 0.30, c.y),
                pos2(c.x - s * 0.20, c.y + s * 0.50),
            ];
            painter.add(Shape::line(pts, stroke));
        }
        Icon::Back => {
            let pts = vec![
                pos2(c.x + s * 0.28, c.y - s * 0.56),
                pos2(c.x - s * 0.28, c.y),
                pos2(c.x + s * 0.28, c.y + s * 0.56),
            ];
            painter.add(Shape::line(pts, stroke));
        }
        Icon::Forward => {
            let pts = vec![
                pos2(c.x - s * 0.28, c.y - s * 0.56),
                pos2(c.x + s * 0.28, c.y),
                pos2(c.x - s * 0.28, c.y + s * 0.56),
            ];
            painter.add(Shape::line(pts, stroke));
        }
        Icon::Up => {
            painter.line_segment(
                [pos2(c.x, c.y + s * 0.62), pos2(c.x, c.y - s * 0.56)],
                stroke,
            );
            let pts = vec![
                pos2(c.x - s * 0.44, c.y - s * 0.14),
                pos2(c.x, c.y - s * 0.56),
                pos2(c.x + s * 0.44, c.y - s * 0.14),
            ];
            painter.add(Shape::line(pts, stroke));
        }
        Icon::Refresh => {
            // 平滑 20 段圆弧 + 精准小箭头
            let r = s * 0.60;
            let start = -0.35_f32;
            let end = start + TAU * 0.78;
            let pts = arc_points(c, r, start, end, 20);
            painter.add(Shape::line(pts, stroke));
            let tip = pos2(c.x + start.cos() * r, c.y + start.sin() * r);
            // 沿顺时针方向回指末端，箭头朝向右上弧尾切线
            draw_arrowhead(painter, tip, start - FRAC_PI_2 + 0.18, s * 0.42, stroke);
        }
        Icon::Search => {
            let center = pos2(c.x - s * 0.16, c.y - s * 0.16);
            painter.circle_filled(center, s * 0.50, with_alpha(color, 0.08));
            painter.circle_stroke(center, s * 0.50, stroke);
            painter.line_segment(
                [
                    pos2(c.x + s * 0.22, c.y + s * 0.22),
                    pos2(c.x + s * 0.72, c.y + s * 0.72),
                ],
                stroke,
            );
        }
        Icon::SendToBoard => {
            let outer = Rect::from_center_size(c, vec2(s * 1.58, s * 1.38));
            painter.rect_filled(outer, CornerRadius::same(3), with_alpha(color, 0.08));
            painter.rect_stroke(outer, CornerRadius::same(3), thin, StrokeKind::Inside);
            painter.line_segment(
                [pos2(c.x - s * 0.34, c.y), pos2(c.x + s * 0.34, c.y)],
                stroke,
            );
            painter.line_segment(
                [pos2(c.x, c.y - s * 0.34), pos2(c.x, c.y + s * 0.34)],
                stroke,
            );
        }
        Icon::Copy => {
            // 背页采用开放折线，确保在任何透明/玻璃/悬停背景上都无底色遮挡错误
            let back_pts = vec![
                pos2(c.x - s * 0.66, c.y + s * 0.28),
                pos2(c.x - s * 0.66, c.y - s * 0.66),
                pos2(c.x + s * 0.28, c.y - s * 0.66),
            ];
            painter.add(Shape::line(back_pts, thin));
            let front = Rect::from_min_size(
                pos2(c.x - s * 0.26, c.y - s * 0.26),
                vec2(s * 0.98, s * 1.04),
            );
            painter.rect_filled(front, CornerRadius::same(2), with_alpha(color, 0.12));
            painter.rect_stroke(front, CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        Icon::Cursor => {
            // 闭合平滑箭头 + 柔和半透明填充（以两个三角形精确填充凹箭头）
            let tip = pos2(c.x - s * 0.44, c.y - s * 0.72);
            let left_b = pos2(c.x - s * 0.44, c.y + s * 0.64);
            let notch = pos2(c.x - s * 0.04, c.y + s * 0.22);
            let right_m = pos2(c.x + s * 0.54, c.y + s * 0.20);
            let fill = with_alpha(color, 0.26);
            let mut mesh = Mesh::default();
            mesh.colored_vertex(tip, fill);
            mesh.colored_vertex(left_b, fill);
            mesh.colored_vertex(notch, fill);
            mesh.colored_vertex(right_m, fill);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
            painter.add(Shape::Path(PathShape::closed_line(
                vec![tip, left_b, notch, right_m],
                stroke,
            )));
        }
        Icon::Crop => {
            let d = s * 0.42;
            painter.add(Shape::line(
                vec![
                    pos2(c.x - d, c.y - s * 0.78),
                    pos2(c.x - d, c.y + d),
                    pos2(c.x + s * 0.78, c.y + d),
                ],
                stroke,
            ));
            painter.add(Shape::line(
                vec![
                    pos2(c.x - s * 0.78, c.y - d),
                    pos2(c.x + d, c.y - d),
                    pos2(c.x + d, c.y + s * 0.78),
                ],
                thin,
            ));
        }
        Icon::Pipette => {
            // 斜向吸管机身 + 顶部圆润挤压球 + 细尖
            let bulb = pos2(c.x + s * 0.46, c.y - s * 0.46);
            painter.circle_filled(bulb, s * 0.26, with_alpha(color, 0.45));
            painter.circle_stroke(bulb, s * 0.26, thin);
            painter.line_segment(
                [
                    pos2(c.x + s * 0.04, c.y - s * 0.34),
                    pos2(c.x + s * 0.34, c.y - s * 0.04),
                ],
                stroke,
            );
            let tube = vec![
                pos2(c.x + s * 0.08, c.y - s * 0.24),
                pos2(c.x + s * 0.24, c.y - s * 0.08),
                pos2(c.x - s * 0.44, c.y + s * 0.60),
                pos2(c.x - s * 0.66, c.y + s * 0.66),
                pos2(c.x - s * 0.60, c.y + s * 0.44),
            ];
            painter.add(Shape::Path(PathShape::closed_line(tube, thin)));
        }
        Icon::Note => {
            let r = Rect::from_center_size(c, vec2(s * 1.44, s * 1.56));
            painter.rect_filled(r, CornerRadius::same(2), with_alpha(color, 0.08));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    pos2(r.left() + s * 0.28, c.y - s * 0.26),
                    pos2(r.right() - s * 0.28, c.y - s * 0.26),
                ],
                thin,
            );
            painter.line_segment(
                [
                    pos2(r.left() + s * 0.28, c.y + s * 0.14),
                    pos2(r.right() - s * 0.46, c.y + s * 0.14),
                ],
                thin,
            );
        }
        Icon::AlignRow => {
            let h = s * 1.18;
            for dx in [-s * 0.58, 0.0, s * 0.58] {
                let r = Rect::from_center_size(pos2(c.x + dx, c.y), vec2(s * 0.36, h));
                painter.rect_filled(r, CornerRadius::same(2), with_alpha(color, 0.16));
                painter.rect_stroke(r, CornerRadius::same(2), thin, StrokeKind::Inside);
            }
        }
        Icon::FitView => {
            let o = s * 0.68;
            let k = s * 0.36;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = pos2(c.x + sx * o, c.y + sy * o);
                painter.add(Shape::line(
                    vec![
                        pos2(corner.x - sx * k, corner.y),
                        corner,
                        pos2(corner.x, corner.y - sy * k),
                    ],
                    stroke,
                ));
            }
        }
        Icon::Check => {
            painter.add(Shape::line(
                vec![
                    pos2(c.x - s * 0.54, c.y + s * 0.04),
                    pos2(c.x - s * 0.12, c.y + s * 0.46),
                    pos2(c.x + s * 0.62, c.y - s * 0.42),
                ],
                stroke,
            ));
        }
        // ── 媒体控制 ──────────────────────────────────────────────────────────
        Icon::Play => {
            // 光学居中右偏三角
            let pts = vec![
                pos2(c.x - s * 0.40, c.y - s * 0.62),
                pos2(c.x + s * 0.62, c.y),
                pos2(c.x - s * 0.40, c.y + s * 0.62),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::new(1.0, color)));
        }
        Icon::Pause => {
            let bar_w = (s * 0.38).max(2.0);
            let bar_h = s * 1.24;
            let cr = CornerRadius::same(2);
            let left = Rect::from_center_size(pos2(c.x - s * 0.34, c.y), vec2(bar_w, bar_h));
            let right = Rect::from_center_size(pos2(c.x + s * 0.34, c.y), vec2(bar_w, bar_h));
            painter.rect_filled(left, cr, color);
            painter.rect_filled(right, cr, color);
        }
        Icon::VolumeHigh => {
            paint_speaker_body(painter, c, s, color, thin);
            let origin = pos2(c.x + s * 0.06, c.y);
            let w1 = arc_points(origin, s * 0.36, -0.78, 0.78, 10);
            let w2 = arc_points(origin, s * 0.66, -0.82, 0.82, 12);
            painter.add(Shape::line(w1, thin));
            painter.add(Shape::line(w2, thin));
        }
        Icon::VolumeMute => {
            paint_speaker_body(painter, c, s, color, thin);
            let x_c = pos2(c.x + s * 0.46, c.y);
            let r = s * 0.24;
            painter.line_segment(
                [pos2(x_c.x - r, x_c.y - r), pos2(x_c.x + r, x_c.y + r)],
                stroke,
            );
            painter.line_segment(
                [pos2(x_c.x + r, x_c.y - r), pos2(x_c.x - r, x_c.y + r)],
                stroke,
            );
        }
        Icon::Rewind => {
            let tri_stroke = Stroke::new(0.9, color);
            let h = s * 0.48;
            let right_tri = vec![
                pos2(c.x - s * 0.04, c.y),
                pos2(c.x + s * 0.66, c.y - h),
                pos2(c.x + s * 0.66, c.y + h),
            ];
            let left_tri = vec![
                pos2(c.x - s * 0.72, c.y),
                pos2(c.x - s * 0.02, c.y - h),
                pos2(c.x - s * 0.02, c.y + h),
            ];
            painter.add(Shape::convex_polygon(left_tri, color, tri_stroke));
            painter.add(Shape::convex_polygon(right_tri, color, tri_stroke));
        }
        Icon::FastForward => {
            let tri_stroke = Stroke::new(0.9, color);
            let h = s * 0.48;
            let left_tri = vec![
                pos2(c.x + s * 0.04, c.y),
                pos2(c.x - s * 0.66, c.y - h),
                pos2(c.x - s * 0.66, c.y + h),
            ];
            let right_tri = vec![
                pos2(c.x + s * 0.72, c.y),
                pos2(c.x + s * 0.02, c.y - h),
                pos2(c.x + s * 0.02, c.y + h),
            ];
            painter.add(Shape::convex_polygon(left_tri, color, tri_stroke));
            painter.add(Shape::convex_polygon(right_tri, color, tri_stroke));
        }
        Icon::SkipPrev => {
            let bar_w = (s * 0.24).max(1.6);
            let bar = Rect::from_center_size(pos2(c.x - s * 0.56, c.y), vec2(bar_w, s * 1.06));
            painter.rect_filled(bar, CornerRadius::same(1), color);
            let tri = vec![
                pos2(c.x - s * 0.34, c.y),
                pos2(c.x + s * 0.56, c.y - s * 0.54),
                pos2(c.x + s * 0.56, c.y + s * 0.54),
            ];
            painter.add(Shape::convex_polygon(tri, color, Stroke::new(0.9, color)));
        }
        Icon::SkipNext => {
            let tri = vec![
                pos2(c.x + s * 0.34, c.y),
                pos2(c.x - s * 0.56, c.y - s * 0.54),
                pos2(c.x - s * 0.56, c.y + s * 0.54),
            ];
            painter.add(Shape::convex_polygon(tri, color, Stroke::new(0.9, color)));
            let bar_w = (s * 0.24).max(1.6);
            let bar = Rect::from_center_size(pos2(c.x + s * 0.56, c.y), vec2(bar_w, s * 1.06));
            painter.rect_filled(bar, CornerRadius::same(1), color);
        }
        Icon::Repeat => {
            let l = c.x - s * 0.68;
            let r_x = c.x + s * 0.68;
            let t = c.y - s * 0.44;
            let b = c.y + s * 0.44;
            let rad = s * 0.32;
            // 上半环：左竖上升圆角 -> 顶部向右箭头
            let mut top_pts = vec![pos2(l, c.y - s * 0.02)];
            top_pts.extend(arc_points(pos2(l + rad, t + rad), rad, PI, 1.5 * PI, 7));
            top_pts.push(pos2(r_x - s * 0.06, t));
            painter.add(Shape::line(top_pts, stroke));
            draw_arrowhead(painter, pos2(r_x, t), 0.0, s * 0.34, stroke);

            // 下半环：右竖下降圆角 -> 底部向左箭头
            let mut bot_pts = vec![pos2(r_x, c.y + s * 0.02)];
            bot_pts.extend(arc_points(pos2(r_x - rad, b - rad), rad, 0.0, FRAC_PI_2, 7));
            bot_pts.push(pos2(l + s * 0.06, b));
            painter.add(Shape::line(bot_pts, stroke));
            draw_arrowhead(painter, pos2(l, b), PI, s * 0.34, stroke);
        }
        Icon::Fullscreen => {
            let o = s * 0.68;
            let k = s * 0.36;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = pos2(c.x + sx * o, c.y + sy * o);
                painter.add(Shape::line(
                    vec![
                        pos2(corner.x - sx * k, corner.y),
                        corner,
                        pos2(corner.x, corner.y - sy * k),
                    ],
                    stroke,
                ));
            }
        }
        Icon::ExitFullscreen => {
            let o = s * 0.28;
            let k = s * 0.40;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = pos2(c.x + sx * o, c.y + sy * o);
                painter.add(Shape::line(
                    vec![
                        pos2(corner.x + sx * k, corner.y),
                        corner,
                        pos2(corner.x, corner.y + sy * k),
                    ],
                    stroke,
                ));
            }
        }
        // ── 参考板操作 ────────────────────────────────────────────────────────
        Icon::Undo => {
            // 左回弯箭头
            let arc_c = pos2(c.x + s * 0.14, c.y + s * 0.16);
            let mut pts = arc_points(arc_c, s * 0.46, FRAC_PI_2, -FRAC_PI_2, 12);
            pts.push(pos2(c.x - s * 0.56, c.y - s * 0.30));
            painter.add(Shape::line(pts, stroke));
            draw_arrowhead(
                painter,
                pos2(c.x - s * 0.58, c.y - s * 0.30),
                PI,
                s * 0.38,
                stroke,
            );
        }
        Icon::Redo => {
            // 右回弯箭头（与 Undo 严格镜像）
            let arc_c = pos2(c.x - s * 0.14, c.y + s * 0.16);
            let mut pts = arc_points(arc_c, s * 0.46, FRAC_PI_2, 3.0 * FRAC_PI_2, 12);
            pts.push(pos2(c.x + s * 0.56, c.y - s * 0.30));
            painter.add(Shape::line(pts, stroke));
            draw_arrowhead(
                painter,
                pos2(c.x + s * 0.58, c.y - s * 0.30),
                0.0,
                s * 0.38,
                stroke,
            );
        }
        Icon::RotateCw => {
            let r = s * 0.58;
            let start = -FRAC_PI_2 - 2.3;
            let end = 0.25_f32;
            let pts = arc_points(c, r, start, end, 18);
            painter.add(Shape::line(pts, stroke));
            let tip = pos2(c.x + end.cos() * r, c.y + end.sin() * r);
            draw_arrowhead(painter, tip, end + FRAC_PI_2, s * 0.40, stroke);
        }
        Icon::BringFront => {
            let back = Rect::from_min_size(
                pos2(c.x - s * 0.72, c.y - s * 0.72),
                vec2(s * 0.96, s * 0.96),
            );
            let front = Rect::from_min_size(
                pos2(c.x - s * 0.24, c.y - s * 0.24),
                vec2(s * 0.98, s * 0.98),
            );
            painter.rect_stroke(
                back,
                CornerRadius::same(2),
                Stroke::new(thin.width, with_alpha(color, 0.52)),
                StrokeKind::Inside,
            );
            painter.rect_filled(front, CornerRadius::same(2), with_alpha(color, 0.26));
            painter.rect_stroke(front, CornerRadius::same(2), stroke, StrokeKind::Inside);
            // 前景中心微弱向上置顶箭头
            painter.add(Shape::line(
                vec![
                    pos2(front.center().x - s * 0.20, front.center().y + s * 0.10),
                    pos2(front.center().x, front.center().y - s * 0.12),
                    pos2(front.center().x + s * 0.20, front.center().y + s * 0.10),
                ],
                thin,
            ));
        }
        Icon::Save => {
            let body = Rect::from_center_size(c, vec2(s * 1.48, s * 1.48));
            painter.rect_filled(body, CornerRadius::same(3), with_alpha(color, 0.08));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 顶部金属滑槽
            let top_slot = Rect::from_min_size(
                pos2(body.left() + s * 0.30, body.top()),
                vec2(s * 0.72, s * 0.48),
            );
            painter.rect_filled(top_slot, CornerRadius::same(1), with_alpha(color, 0.22));
            painter.rect_stroke(top_slot, CornerRadius::same(1), thin, StrokeKind::Inside);
            // 底部标签区
            let label = Rect::from_min_max(
                pos2(body.left() + s * 0.26, body.bottom() - s * 0.54),
                pos2(body.right() - s * 0.26, body.bottom()),
            );
            painter.rect_stroke(label, CornerRadius::same(1), thin, StrokeKind::Inside);
        }
        Icon::Eye => {
            let n = 12;
            let mut top = Vec::with_capacity(n + 1);
            let mut bot = Vec::with_capacity(n + 1);
            let w = s * 0.84;
            let h = s * 0.56;
            for i in 0..=n {
                let t = (i as f32) / (n as f32);
                let x = c.x - w + 2.0 * w * t;
                let curve = (t * PI).sin();
                top.push(pos2(x, c.y - h * curve));
                bot.push(pos2(x, c.y + h * curve));
            }
            painter.add(Shape::line(top, stroke));
            painter.add(Shape::line(bot, stroke));
            painter.circle_stroke(c, s * 0.30, thin);
            painter.circle_filled(c, s * 0.14, color);
        }
        // ── 3D 与视口 ─────────────────────────────────────────────────────────
        Icon::Grid => {
            let outer = Rect::from_center_size(c, vec2(s * 1.56, s * 1.56));
            painter.rect_stroke(outer, CornerRadius::same(2), stroke, StrokeKind::Inside);
            let inner = Stroke::new(thin.width, with_alpha(color, 0.72));
            for f in [1.0 / 3.0_f32, 2.0 / 3.0_f32] {
                let x = outer.left() + outer.width() * f;
                let y = outer.top() + outer.height() * f;
                painter.line_segment([pos2(x, outer.top()), pos2(x, outer.bottom())], inner);
                painter.line_segment([pos2(outer.left(), y), pos2(outer.right(), y)], inner);
            }
        }
        Icon::Wireframe => {
            // 线框等距立方体 + 内部虚化背棱
            let top = pos2(c.x, c.y - s * 0.74);
            let ur = pos2(c.x + s * 0.66, c.y - s * 0.36);
            let lr = pos2(c.x + s * 0.66, c.y + s * 0.36);
            let bot = pos2(c.x, c.y + s * 0.74);
            let ll = pos2(c.x - s * 0.66, c.y + s * 0.36);
            let ul = pos2(c.x - s * 0.66, c.y - s * 0.36);
            let mid = pos2(c.x, c.y + s * 0.02);
            let faint = Stroke::new(thin.width * 0.9, with_alpha(color, 0.42));
            // 内部对角面网格线
            painter.line_segment([ul, lr], faint);
            painter.line_segment([ur, ll], faint);
            painter.line_segment([top, bot], faint);
            // 外轮廓与可见棱
            painter.add(Shape::Path(PathShape::closed_line(
                vec![top, ur, lr, bot, ll, ul],
                stroke,
            )));
            painter.line_segment([ul, mid], thin);
            painter.line_segment([ur, mid], thin);
            painter.line_segment([mid, bot], thin);
        }
        Icon::Expand => {
            let d = s * 0.64;
            let tr = pos2(c.x + d, c.y - d);
            let bl = pos2(c.x - d, c.y + d);
            painter.line_segment([pos2(c.x + s * 0.14, c.y - s * 0.14), tr], stroke);
            draw_arrowhead(painter, tr, -FRAC_PI_2 * 0.5, s * 0.38, stroke);
            painter.line_segment([pos2(c.x - s * 0.14, c.y + s * 0.14), bl], stroke);
            draw_arrowhead(painter, bl, PI - FRAC_PI_2 * 0.5, s * 0.38, stroke);
        }
        Icon::Collapse => {
            let p1 = pos2(c.x + s * 0.16, c.y - s * 0.16);
            let p2 = pos2(c.x - s * 0.16, c.y + s * 0.16);
            painter.line_segment([pos2(c.x + s * 0.68, c.y - s * 0.68), p1], stroke);
            draw_arrowhead(painter, p1, PI - FRAC_PI_2 * 0.5, s * 0.36, stroke);
            painter.line_segment([pos2(c.x - s * 0.68, c.y + s * 0.68), p2], stroke);
            draw_arrowhead(painter, p2, -FRAC_PI_2 * 0.5, s * 0.36, stroke);
        }
        // ── 媒体类型占位 ──────────────────────────────────────────────────────
        Icon::Image => {
            let frame = Rect::from_center_size(c, vec2(s * 1.68, s * 1.38));
            painter.rect_filled(frame, CornerRadius::same(3), with_alpha(color, 0.08));
            painter.rect_stroke(frame, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 太阳
            painter.circle_filled(
                pos2(frame.left() + s * 0.48, frame.top() + s * 0.42),
                s * 0.16,
                with_alpha(color, 0.85),
            );
            // 层叠山峰
            let mtn = vec![
                pos2(frame.left() + s * 0.12, frame.bottom() - s * 0.10),
                pos2(c.x - s * 0.18, c.y + s * 0.06),
                pos2(c.x + s * 0.10, c.y + s * 0.32),
                pos2(c.x + s * 0.38, c.y - s * 0.06),
                pos2(frame.right() - s * 0.12, frame.bottom() - s * 0.10),
            ];
            painter.add(Shape::line(mtn, thin));
        }
        Icon::Video => {
            let frame = Rect::from_center_size(c, vec2(s * 1.72, s * 1.34));
            painter.rect_filled(frame, CornerRadius::same(3), with_alpha(color, 0.08));
            painter.rect_stroke(frame, CornerRadius::same(3), stroke, StrokeKind::Inside);
            // 居中微型播放三角
            let tri = vec![
                pos2(c.x - s * 0.22, c.y - s * 0.32),
                pos2(c.x + s * 0.32, c.y),
                pos2(c.x - s * 0.22, c.y + s * 0.32),
            ];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Audio => {
            let heights = [0.34_f32, 0.72, 1.0, 0.62, 0.38];
            let spacing = s * 0.34;
            let bar_w = (s * 0.18).max(1.5);
            for (i, h) in heights.iter().enumerate() {
                let x = c.x + (i as f32 - 2.0) * spacing;
                let bar = Rect::from_center_size(pos2(x, c.y), vec2(bar_w, s * 1.32 * h));
                painter.rect_filled(bar, CornerRadius::same(2), color);
            }
        }
        Icon::Model3D => {
            let top = pos2(c.x, c.y - s * 0.76);
            let ur = pos2(c.x + s * 0.68, c.y - s * 0.36);
            let lr = pos2(c.x + s * 0.68, c.y + s * 0.36);
            let bot = pos2(c.x, c.y + s * 0.76);
            let ll = pos2(c.x - s * 0.68, c.y + s * 0.36);
            let ul = pos2(c.x - s * 0.68, c.y - s * 0.36);
            let mid = pos2(c.x, c.y + s * 0.02);
            // 顶面轻微高光填充营造立体光影
            painter.add(Shape::convex_polygon(
                vec![top, ur, mid, ul],
                with_alpha(color, 0.30),
                Stroke::NONE,
            ));
            painter.add(Shape::convex_polygon(
                vec![ul, mid, bot, ll],
                with_alpha(color, 0.14),
                Stroke::NONE,
            ));
            painter.add(Shape::Path(PathShape::closed_line(
                vec![top, ur, lr, bot, ll, ul],
                stroke,
            )));
            painter.line_segment([ul, mid], thin);
            painter.line_segment([ur, mid], thin);
            painter.line_segment([mid, bot], thin);
        }
        Icon::Pdf => {
            let fold = s * 0.42;
            let l = c.x - s * 0.58;
            let r = c.x + s * 0.58;
            let t = c.y - s * 0.76;
            let b = c.y + s * 0.76;
            let outline = vec![
                pos2(l, t),
                pos2(r - fold, t),
                pos2(r, t + fold),
                pos2(r, b),
                pos2(l, b),
            ];
            painter.add(Shape::Path(PathShape::closed_line(outline, stroke)));
            painter.add(Shape::line(
                vec![
                    pos2(r - fold, t),
                    pos2(r - fold, t + fold),
                    pos2(r, t + fold),
                ],
                thin,
            ));
            painter.line_segment(
                [
                    pos2(l + s * 0.24, c.y + s * 0.04),
                    pos2(r - s * 0.24, c.y + s * 0.04),
                ],
                thin,
            );
            painter.line_segment(
                [
                    pos2(l + s * 0.24, c.y + s * 0.38),
                    pos2(r - s * 0.40, c.y + s * 0.38),
                ],
                thin,
            );
        }
        // ── 通用操作 ──────────────────────────────────────────────────────────
        Icon::ExternalLink => {
            let o = s * 0.64;
            // 开放左上/左下/右下圆角盒
            painter.add(Shape::line(
                vec![
                    pos2(c.x + s * 0.04, c.y - o),
                    pos2(c.x - o, c.y - o),
                    pos2(c.x - o, c.y + o),
                    pos2(c.x + o, c.y + o),
                    pos2(c.x + o, c.y - s * 0.04),
                ],
                thin,
            ));
            let tip = pos2(c.x + o, c.y - o);
            painter.line_segment([pos2(c.x - s * 0.14, c.y + s * 0.14), tip], stroke);
            painter.add(Shape::line(
                vec![
                    pos2(tip.x - s * 0.46, tip.y),
                    tip,
                    pos2(tip.x, tip.y + s * 0.46),
                ],
                stroke,
            ));
        }
        Icon::Restore => {
            // 逆时针回溯圆弧 + 左下箭头
            let r = s * 0.60;
            let start = -FRAC_PI_2 - 0.55;
            let end = start + TAU * 0.78;
            let pts = arc_points(c, r, start, end, 20);
            painter.add(Shape::line(pts, stroke));
            let tip = pos2(c.x + start.cos() * r, c.y + start.sin() * r);
            draw_arrowhead(painter, tip, start + FRAC_PI_2 + 0.18, s * 0.42, stroke);
        }
        Icon::Sparkles => {
            fill_four_point_sparkle(
                painter,
                pos2(c.x - s * 0.16, c.y + s * 0.08),
                s * 0.60,
                color,
            );
            fill_four_point_sparkle(
                painter,
                pos2(c.x + s * 0.46, c.y - s * 0.44),
                s * 0.30,
                with_alpha(color, 0.90),
            );
            painter.circle_filled(
                pos2(c.x + s * 0.44, c.y + s * 0.48),
                (s * 0.10).max(1.0),
                with_alpha(color, 0.72),
            );
        }
        Icon::CloseSmall => {
            let r = s * 0.42;
            painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], thin);
            painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], thin);
        }
        // ── 阶段 1B 增强操作 ──────────────────────────────────────────────────
        Icon::Settings => {
            // 精致 6 齿圆润齿轮轮廓 + 中心圆孔
            let outer_r = s * 0.78;
            let inner_r = s * 0.56;
            let teeth = 6_usize;
            let mut pts = Vec::with_capacity(teeth * 4);
            for i in 0..teeth {
                let base = (i as f32) * TAU / (teeth as f32) - FRAC_PI_2;
                let step = TAU / (teeth as f32);
                let a0 = base - step * 0.24;
                let a1 = base - step * 0.14;
                let a2 = base + step * 0.14;
                let a3 = base + step * 0.24;
                pts.push(pos2(c.x + a0.cos() * inner_r, c.y + a0.sin() * inner_r));
                pts.push(pos2(c.x + a1.cos() * outer_r, c.y + a1.sin() * outer_r));
                pts.push(pos2(c.x + a2.cos() * outer_r, c.y + a2.sin() * outer_r));
                pts.push(pos2(c.x + a3.cos() * inner_r, c.y + a3.sin() * inner_r));
            }
            painter.add(Shape::Path(PathShape::closed_line(pts, stroke)));
            painter.circle_filled(c, s * 0.25, with_alpha(color, 0.18));
            painter.circle_stroke(c, s * 0.26, thin);
        }
        Icon::Grayscale => {
            // 外圆环 + 左半实心填充（对比圆）
            let r = s * 0.68;
            let segs = 12_usize;
            let mut mesh = Mesh::default();
            mesh.colored_vertex(c, color);
            for i in 0..=segs {
                let a = FRAC_PI_2 + (i as f32 / segs as f32) * PI;
                mesh.colored_vertex(pos2(c.x + a.cos() * r, c.y + a.sin() * r), color);
            }
            for i in 0..segs as u32 {
                mesh.add_triangle(0, i + 1, i + 2);
            }
            painter.add(Shape::mesh(mesh));
            painter.circle_stroke(c, r, stroke);
        }
        Icon::Lock => {
            // 闭合挂锁：顶部拱形锁梁 + 圆角锁体 + 锁孔点
            let body = Rect::from_center_size(pos2(c.x, c.y + s * 0.24), vec2(s * 1.18, s * 0.88));
            let shackle_c = pos2(c.x, body.top() - s * 0.08);
            let shackle_r = s * 0.34;
            let mut shackle = vec![pos2(shackle_c.x - shackle_r, body.top() + 0.5)];
            shackle.extend(arc_points(shackle_c, shackle_r, PI, TAU, 12));
            shackle.push(pos2(shackle_c.x + shackle_r, body.top() + 0.5));
            painter.add(Shape::line(shackle, stroke));
            painter.rect_filled(body, CornerRadius::same(3), with_alpha(color, 0.18));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.circle_filled(
                pos2(c.x, body.center().y - s * 0.04),
                (s * 0.12).max(1.1),
                color,
            );
            painter.line_segment(
                [
                    pos2(c.x, body.center().y + s * 0.04),
                    pos2(c.x, body.center().y + s * 0.22),
                ],
                thin,
            );
        }
        Icon::Unlock => {
            // 打开挂锁：锁梁左侧抬起
            let body = Rect::from_center_size(pos2(c.x, c.y + s * 0.24), vec2(s * 1.18, s * 0.88));
            let shackle_c = pos2(c.x + s * 0.14, body.top() - s * 0.14);
            let shackle_r = s * 0.34;
            let mut shackle = arc_points(shackle_c, shackle_r, PI * 1.15, TAU, 12);
            shackle.push(pos2(shackle_c.x + shackle_r, body.top() + 0.5));
            painter.add(Shape::line(shackle, stroke));
            painter.rect_filled(body, CornerRadius::same(3), with_alpha(color, 0.16));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.circle_filled(
                pos2(c.x, body.center().y - s * 0.04),
                (s * 0.12).max(1.1),
                color,
            );
        }
        Icon::AlignLeft => {
            // 左侧竖基准线 + 两条不等长横条
            let lx = c.x - s * 0.66;
            painter.line_segment([pos2(lx, c.y - s * 0.72), pos2(lx, c.y + s * 0.72)], stroke);
            let top_bar = Rect::from_min_size(
                pos2(lx + s * 0.24, c.y - s * 0.44),
                vec2(s * 1.08, s * 0.32),
            );
            let bot_bar = Rect::from_min_size(
                pos2(lx + s * 0.24, c.y + s * 0.12),
                vec2(s * 0.68, s * 0.32),
            );
            painter.rect_filled(top_bar, CornerRadius::same(2), with_alpha(color, 0.22));
            painter.rect_stroke(top_bar, CornerRadius::same(2), thin, StrokeKind::Inside);
            painter.rect_filled(bot_bar, CornerRadius::same(2), with_alpha(color, 0.38));
            painter.rect_stroke(bot_bar, CornerRadius::same(2), thin, StrokeKind::Inside);
        }
        Icon::AlignTop => {
            // 顶部横基准线 + 两条不等高竖条
            let ty = c.y - s * 0.66;
            painter.line_segment([pos2(c.x - s * 0.72, ty), pos2(c.x + s * 0.72, ty)], stroke);
            let left_bar = Rect::from_min_size(
                pos2(c.x - s * 0.44, ty + s * 0.24),
                vec2(s * 0.32, s * 1.08),
            );
            let right_bar = Rect::from_min_size(
                pos2(c.x + s * 0.12, ty + s * 0.24),
                vec2(s * 0.32, s * 0.68),
            );
            painter.rect_filled(left_bar, CornerRadius::same(2), with_alpha(color, 0.22));
            painter.rect_stroke(left_bar, CornerRadius::same(2), thin, StrokeKind::Inside);
            painter.rect_filled(right_bar, CornerRadius::same(2), with_alpha(color, 0.38));
            painter.rect_stroke(right_bar, CornerRadius::same(2), thin, StrokeKind::Inside);
        }
        Icon::Export => {
            // 底部开放托盘 + 向上导出箭头
            let o = s * 0.66;
            painter.add(Shape::line(
                vec![
                    pos2(c.x - o, c.y + s * 0.04),
                    pos2(c.x - o, c.y + o),
                    pos2(c.x + o, c.y + o),
                    pos2(c.x + o, c.y + s * 0.04),
                ],
                stroke,
            ));
            let tip = pos2(c.x, c.y - s * 0.72);
            painter.line_segment([pos2(c.x, c.y + s * 0.30), tip], stroke);
            draw_arrowhead(painter, tip, -FRAC_PI_2, s * 0.42, stroke);
        }
        Icon::FolderPlus => {
            // 开放文件夹轮廓 + 右下/中心小加号
            let back = Rect::from_center_size(pos2(c.x, c.y + s * 0.08), vec2(s * 1.66, s * 1.12));
            let outline = vec![
                pos2(back.left(), back.bottom()),
                pos2(back.left(), back.top() - s * 0.22),
                pos2(back.left() + s * 0.56, back.top() - s * 0.22),
                pos2(back.left() + s * 0.74, back.top()),
                pos2(back.right(), back.top()),
                pos2(back.right(), back.bottom()),
            ];
            painter.add(Shape::convex_polygon(
                outline.clone(),
                with_alpha(color, 0.12),
                Stroke::NONE,
            ));
            painter.add(Shape::Path(PathShape::closed_line(outline, thin)));
            let pc = pos2(c.x, c.y + s * 0.14);
            let pr = s * 0.28;
            painter.line_segment([pos2(pc.x - pr, pc.y), pos2(pc.x + pr, pc.y)], stroke);
            painter.line_segment([pos2(pc.x, pc.y - pr), pos2(pc.x, pc.y + pr)], stroke);
        }
        Icon::Rename => {
            // 斜 45° 铅笔 + 笔尖
            let p_tip = pos2(c.x - s * 0.68, c.y + s * 0.68);
            let p_n1 = pos2(c.x - s * 0.52, c.y + s * 0.24);
            let p_n2 = pos2(c.x - s * 0.24, c.y + s * 0.52);
            let p_b1 = pos2(c.x + s * 0.36, c.y - s * 0.64);
            let p_b2 = pos2(c.x + s * 0.64, c.y - s * 0.36);
            let body = vec![p_n1, p_b1, p_b2, p_n2];
            painter.add(Shape::convex_polygon(
                body.clone(),
                with_alpha(color, 0.20),
                Stroke::NONE,
            ));
            painter.add(Shape::Path(PathShape::closed_line(body, thin)));
            painter.add(Shape::Path(PathShape::closed_line(
                vec![p_tip, p_n1, p_n2],
                thin,
            )));
            painter.line_segment(
                [
                    pos2(c.x + s * 0.18, c.y - s * 0.46),
                    pos2(c.x + s * 0.46, c.y - s * 0.18),
                ],
                thin,
            );
        }
        Icon::Layers => {
            // 双层菱形堆叠（用于 Flat View 展平子目录）
            let top_c = pos2(c.x, c.y - s * 0.22);
            let rx = s * 0.78;
            let ry = s * 0.40;
            let top_diamond = vec![
                pos2(top_c.x, top_c.y - ry),
                pos2(top_c.x + rx, top_c.y),
                pos2(top_c.x, top_c.y + ry),
                pos2(top_c.x - rx, top_c.y),
            ];
            painter.add(Shape::convex_polygon(
                top_diamond.clone(),
                with_alpha(color, 0.20),
                Stroke::NONE,
            ));
            painter.add(Shape::Path(PathShape::closed_line(top_diamond, stroke)));
            // 下层半透轮廓
            let dy = s * 0.44;
            painter.add(Shape::line(
                vec![
                    pos2(top_c.x - rx, top_c.y + dy),
                    pos2(top_c.x, top_c.y + ry + dy),
                    pos2(top_c.x + rx, top_c.y + dy),
                ],
                Stroke::new(thin.width, with_alpha(color, 0.85)),
            ));
        }
    }
}

/// 渲染一个 Apple 风格 28×26 圆角矢量图标按钮。
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    active: bool,
    danger_hover: bool,
    tooltip: &str,
) -> egui::Response {
    icon_button_sized(
        ui,
        icon,
        vec2(28.0, 26.0),
        14.0,
        active,
        danger_hover,
        tooltip,
    )
}

/// 渲染一个圆形悬浮矢量图标按钮（适用于媒体播放控制、HUD 快捷圆钮）。
pub fn icon_button_round(
    ui: &mut egui::Ui,
    icon: Icon,
    diameter: f32,
    icon_size: f32,
    active: bool,
    danger_hover: bool,
    tooltip: &str,
) -> egui::Response {
    let d = diameter.max(18.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let hovered = response.hovered();
    let t = ui
        .ctx()
        .animate_bool_responsive(response.id, hovered || active);
    let center = rect.center();
    let radius = d * 0.5;

    let bg = if danger_hover && hovered {
        theme::DANGER
    } else if active {
        theme::EMERALD_SOFT
    } else if response.is_pointer_button_down_on() {
        theme::BG_ELEVATED
    } else if t > 0.01 {
        with_alpha(theme::BG_HOVER, t)
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        ui.painter().circle_filled(center, radius, bg);
    }
    if active && !danger_hover {
        ui.painter().circle_stroke(
            center,
            radius - 0.5,
            Stroke::new(1.0, theme::EMERALD_BORDER),
        );
    }

    let fg = if danger_hover && hovered {
        Color32::WHITE
    } else if active {
        theme::EMERALD_TEXT
    } else if hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let icon_rect = Rect::from_center_size(center, Vec2::splat(icon_size));
    paint_icon(ui.painter(), icon_rect, icon, fg);

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// 渲染指定尺寸的纯矢量图标按钮。
pub fn icon_button_sized(
    ui: &mut egui::Ui,
    icon: Icon,
    size: Vec2,
    icon_size: f32,
    active: bool,
    danger_hover: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    let t = ui
        .ctx()
        .animate_bool_responsive(response.id, hovered || active);
    let cr = CornerRadius::same(7);

    let bg = if danger_hover && hovered {
        theme::DANGER
    } else if active {
        theme::EMERALD_SOFT
    } else if response.is_pointer_button_down_on() {
        theme::BG_ELEVATED
    } else if t > 0.01 {
        with_alpha(theme::BG_HOVER, t)
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, cr, bg);
    }
    if active && !danger_hover {
        ui.painter().rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, theme::EMERALD_BORDER),
            StrokeKind::Inside,
        );
        // 激活态顶部微高光
        ui.painter().line_segment(
            [
                pos2(rect.left() + 6.0, rect.top() + 1.0),
                pos2(rect.right() - 6.0, rect.top() + 1.0),
            ],
            Stroke::new(1.0, theme::GLASS_SPECULAR),
        );
    }
    let fg = if danger_hover && hovered {
        Color32::WHITE
    } else if active {
        theme::EMERALD_TEXT
    } else if hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
    paint_icon(ui.painter(), icon_rect, icon, fg);

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}
