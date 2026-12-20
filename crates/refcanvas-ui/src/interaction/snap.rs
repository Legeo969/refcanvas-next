//! Figma 磁吸排版：拖动 / 缩放参考图时计算邻近图层的边 / 中心对齐与等间距吸附（M4-T1）。
//!
//! 输出直接对接冻结契约 [`refcanvas_core::SnapGuide`]：
//! - 对齐线（边 / 中心对齐）放 [`SnapOutcome::guides`]（渲染层画洋红色）；
//! - 等间距线放 [`SnapOutcome::spacing_guides`]（渲染层画青色）。
//!
//! 本模块是纯函数算法，不接触 `egui` / `wgpu` / 磁盘，便于完整单元测试。

use refcanvas_core::{BoardItemId, SnapGuide, SnapGuideAxis};

/// 世界坐标 AABB。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapRect {
    /// 最小角。
    pub min: [f32; 2],
    /// 最大角。
    pub max: [f32; 2],
}

impl SnapRect {
    /// 由中心与尺寸构造。
    pub fn from_center_size(center: [f32; 2], size: [f32; 2]) -> Self {
        let half = [size[0] * 0.5, size[1] * 0.5];
        Self {
            min: [center[0] - half[0], center[1] - half[1]],
            max: [center[0] + half[0], center[1] + half[1]],
        }
    }

    /// 平移矩形。
    pub fn translated(&self, offset: [f32; 2]) -> Self {
        Self {
            min: [self.min[0] + offset[0], self.min[1] + offset[1]],
            max: [self.max[0] + offset[0], self.max[1] + offset[1]],
        }
    }

    /// 中心点。
    pub fn center(&self) -> [f32; 2] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }

    /// 宽度。
    pub fn width(&self) -> f32 {
        self.max[0] - self.min[0]
    }

    /// 高度。
    pub fn height(&self) -> f32 {
        self.max[1] - self.min[1]
    }
}

/// 参与磁吸的邻近图层。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapCandidate {
    /// 图层标识。
    pub id: BoardItemId,
    /// 世界 AABB。
    pub rect: SnapRect,
}

/// 磁吸配置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapConfig {
    /// 吸附阈值（世界坐标；应用层按 `threshold_px / zoom` 换算后传入）。
    pub threshold_world: f32,
    /// 等间距判定容差（世界坐标）。
    pub spacing_tolerance: f32,
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self {
            threshold_world: 6.0,
            spacing_tolerance: 2.0,
        }
    }
}

/// 磁吸结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapOutcome {
    /// 需要施加给拖动对象的位移（已包含磁吸修正）。
    pub offset: [f32; 2],
    /// 边 / 中心对齐辅助线（洋红）。
    pub guides: Vec<SnapGuide>,
    /// 等间距辅助线（青色）。
    pub spacing_guides: Vec<SnapGuide>,
    /// 是否命中了等间距吸附。
    pub equal_spacing: bool,
}

/// 拖动时的磁吸：对左 / 中 / 右与上 / 中 / 下九条参考线做最近匹配。
///
/// `raw_offset` 是未吸附的拖拽位移，返回的 [`SnapOutcome::offset`] 已叠加吸附修正。
pub fn snap_move(
    dragged: SnapRect,
    others: &[SnapCandidate],
    raw_offset: [f32; 2],
    config: SnapConfig,
) -> SnapOutcome {
    let moved = dragged.translated(raw_offset);
    let mut outcome = SnapOutcome {
        offset: raw_offset,
        ..SnapOutcome::default()
    };
    if others.is_empty() {
        return outcome;
    }

    let threshold = config.threshold_world.max(0.0);
    let mut dx = 0.0_f32;
    let mut best_x = f32::INFINITY;
    let mut dy = 0.0_f32;
    let mut best_y = f32::INFINITY;
    let moved_x = axis_lines(&moved, true);
    let moved_y = axis_lines(&moved, false);
    for other in others {
        for (line, other_line) in moved_x.iter().zip(axis_lines(&other.rect, true)) {
            let delta = other_line - line;
            if delta.abs() <= threshold && delta.abs() < best_x {
                best_x = delta.abs();
                dx = delta;
            }
        }
        for (line, other_line) in moved_y.iter().zip(axis_lines(&other.rect, false)) {
            let delta = other_line - line;
            if delta.abs() <= threshold && delta.abs() < best_y {
                best_y = delta.abs();
                dy = delta;
            }
        }
    }

    outcome.offset = [raw_offset[0] + dx, raw_offset[1] + dy];
    let snapped = dragged.translated(outcome.offset);

    // 对齐线：所有吸附后真正对齐的参考线都画出来（同位置只画一条）。
    let snapped_x = axis_lines(&snapped, true);
    let snapped_y = axis_lines(&snapped, false);
    for other in others {
        for (line, other_line) in snapped_x.iter().zip(axis_lines(&other.rect, true)) {
            if (other_line - line).abs() <= ALIGN_EPSILON {
                push_guide(
                    &mut outcome.guides,
                    SnapGuideAxis::Vertical,
                    *line,
                    snapped.min[1].min(other.rect.min[1]),
                    snapped.max[1].max(other.rect.max[1]),
                );
            }
        }
        for (line, other_line) in snapped_y.iter().zip(axis_lines(&other.rect, false)) {
            if (other_line - line).abs() <= ALIGN_EPSILON {
                push_guide(
                    &mut outcome.guides,
                    SnapGuideAxis::Horizontal,
                    *line,
                    snapped.min[0].min(other.rect.min[0]),
                    snapped.max[0].max(other.rect.max[0]),
                );
            }
        }
    }

    // 等间距：拖动对象恰好夹在两个邻居之间且左右 / 上下间距相等。
    let tolerance = config.spacing_tolerance.max(0.0);
    for (left, right) in equal_spacing_pairs(snapped, others, tolerance) {
        outcome.equal_spacing = true;
        let gap_left = snapped.min[0] - left.rect.max[0];
        let gap_right = right.rect.min[0] - snapped.max[0];
        push_guide(
            &mut outcome.spacing_guides,
            SnapGuideAxis::Vertical,
            snapped.min[0] - gap_left * 0.5,
            snapped.min[1].min(left.rect.min[1]),
            snapped.max[1].max(right.rect.max[1]),
        );
        push_guide(
            &mut outcome.spacing_guides,
            SnapGuideAxis::Vertical,
            snapped.max[0] + gap_right * 0.5,
            snapped.min[1].min(right.rect.min[1]),
            snapped.max[1].max(right.rect.max[1]),
        );
    }
    for (top, bottom) in equal_spacing_pairs_vertical(snapped, others, tolerance) {
        outcome.equal_spacing = true;
        let gap_top = snapped.min[1] - top.rect.max[1];
        let gap_bottom = bottom.rect.min[1] - snapped.max[1];
        push_guide(
            &mut outcome.spacing_guides,
            SnapGuideAxis::Horizontal,
            snapped.min[1] - gap_top * 0.5,
            snapped.min[0].min(top.rect.min[0]),
            snapped.max[0].max(bottom.rect.max[0]),
        );
        push_guide(
            &mut outcome.spacing_guides,
            SnapGuideAxis::Horizontal,
            snapped.max[1] + gap_bottom * 0.5,
            snapped.min[0].min(bottom.rect.min[0]),
            snapped.max[0].max(bottom.rect.max[0]),
        );
    }

    outcome
}

/// 缩放时的磁吸：只吸附正在移动的边（`edges = [左, 上, 右, 下]`）。
///
/// 返回吸附后的矩形与需要绘制的辅助线；不会把矩形压扁（保持至少 1 世界单位的跨度）。
pub fn snap_resize(
    dragged: SnapRect,
    edges: [bool; 4],
    others: &[SnapCandidate],
    config: SnapConfig,
) -> (SnapRect, SnapOutcome) {
    let mut rect = dragged;
    let mut outcome = SnapOutcome::default();
    let threshold = config.threshold_world.max(0.0);
    for other in others {
        let x_lines = [other.rect.min[0], other.rect.center()[0], other.rect.max[0]];
        let y_lines = [other.rect.min[1], other.rect.center()[1], other.rect.max[1]];
        if edges[0]
            && let Some(line) = nearest_line(rect.min[0], &x_lines, threshold)
            && rect.max[0] - line > MIN_SPAN
        {
            rect.min[0] = line;
            push_guide(
                &mut outcome.guides,
                SnapGuideAxis::Vertical,
                line,
                rect.min[1].min(other.rect.min[1]),
                rect.max[1].max(other.rect.max[1]),
            );
        }
        if edges[2]
            && let Some(line) = nearest_line(rect.max[0], &x_lines, threshold)
            && line - rect.min[0] > MIN_SPAN
        {
            rect.max[0] = line;
            push_guide(
                &mut outcome.guides,
                SnapGuideAxis::Vertical,
                line,
                rect.min[1].min(other.rect.min[1]),
                rect.max[1].max(other.rect.max[1]),
            );
        }
        if edges[1]
            && let Some(line) = nearest_line(rect.min[1], &y_lines, threshold)
            && rect.max[1] - line > MIN_SPAN
        {
            rect.min[1] = line;
            push_guide(
                &mut outcome.guides,
                SnapGuideAxis::Horizontal,
                line,
                rect.min[0].min(other.rect.min[0]),
                rect.max[0].max(other.rect.max[0]),
            );
        }
        if edges[3]
            && let Some(line) = nearest_line(rect.max[1], &y_lines, threshold)
            && line - rect.min[1] > MIN_SPAN
        {
            rect.max[1] = line;
            push_guide(
                &mut outcome.guides,
                SnapGuideAxis::Horizontal,
                line,
                rect.min[0].min(other.rect.min[0]),
                rect.max[0].max(other.rect.max[0]),
            );
        }
    }
    outcome.offset = [rect.min[0] - dragged.min[0], rect.min[1] - dragged.min[1]];
    (rect, outcome)
}

/// 对齐判定容差（避免浮点误差导致辅助线闪烁）。
const ALIGN_EPSILON: f32 = 1.0e-3;
/// 缩放吸附时保持的最小跨度（世界坐标）。
const MIN_SPAN: f32 = 1.0;

fn nearest_line(value: f32, lines: &[f32; 3], threshold: f32) -> Option<f32> {
    let mut best: Option<(f32, f32)> = None;
    for line in lines {
        let delta = (line - value).abs();
        if delta <= threshold && best.is_none_or(|(_, best_delta)| delta < best_delta) {
            best = Some((*line, delta));
        }
    }
    best.map(|(line, _)| line)
}

fn axis_lines(rect: &SnapRect, horizontal_axis: bool) -> [f32; 3] {
    let center = rect.center();
    if horizontal_axis {
        [rect.min[0], center[0], rect.max[0]]
    } else {
        [rect.min[1], center[1], rect.max[1]]
    }
}

fn push_guide(
    guides: &mut Vec<SnapGuide>,
    axis: SnapGuideAxis,
    position: f32,
    start: f32,
    end: f32,
) {
    let duplicate = guides.iter().any(|guide| {
        guide.axis == axis
            && (guide.position - position).abs() <= ALIGN_EPSILON
            && (guide.start - start).abs() <= ALIGN_EPSILON
            && (guide.end - end).abs() <= ALIGN_EPSILON
    });
    if duplicate {
        return;
    }
    guides.push(SnapGuide {
        axis,
        position,
        start,
        end,
    });
}

fn equal_spacing_pairs(
    dragged: SnapRect,
    others: &[SnapCandidate],
    tolerance: f32,
) -> Vec<(&SnapCandidate, &SnapCandidate)> {
    let mut pairs = Vec::new();
    for left in others
        .iter()
        .filter(|other| other.rect.max[0] <= dragged.min[0] + tolerance)
    {
        let left_gap = dragged.min[0] - left.rect.max[0];
        if left_gap <= 0.0 {
            continue;
        }
        for right in others
            .iter()
            .filter(|other| other.rect.min[0] >= dragged.max[0] - tolerance)
        {
            let right_gap = right.rect.min[0] - dragged.max[0];
            if right_gap > 0.0 && (left_gap - right_gap).abs() <= tolerance {
                pairs.push((left, right));
            }
        }
    }
    pairs
}

fn equal_spacing_pairs_vertical(
    dragged: SnapRect,
    others: &[SnapCandidate],
    tolerance: f32,
) -> Vec<(&SnapCandidate, &SnapCandidate)> {
    let mut pairs = Vec::new();
    for top in others
        .iter()
        .filter(|other| other.rect.max[1] <= dragged.min[1] + tolerance)
    {
        let top_gap = dragged.min[1] - top.rect.max[1];
        if top_gap <= 0.0 {
            continue;
        }
        for bottom in others
            .iter()
            .filter(|other| other.rect.min[1] >= dragged.max[1] - tolerance)
        {
            let bottom_gap = bottom.rect.min[1] - dragged.max[1];
            if bottom_gap > 0.0 && (top_gap - bottom_gap).abs() <= tolerance {
                pairs.push((top, bottom));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min: [f32; 2], max: [f32; 2]) -> SnapRect {
        SnapRect { min, max }
    }

    fn candidate(id: u64, min: [f32; 2], max: [f32; 2]) -> SnapCandidate {
        SnapCandidate {
            id: BoardItemId(id),
            rect: rect(min, max),
        }
    }

    fn config() -> SnapConfig {
        SnapConfig {
            threshold_world: 8.0,
            spacing_tolerance: 1.0,
        }
    }

    #[test]
    fn left_edges_snap_within_threshold_and_emit_guide() {
        // 目标图层左边在 x=100；拖动图层左边落在 104，阈值 8 → 应吸附到 100。
        let dragged = rect([104.0, 0.0], [204.0, 100.0]);
        let others = [candidate(1, [100.0, 200.0], [200.0, 300.0])];
        let outcome = snap_move(dragged, &others, [0.0, 0.0], config());
        assert!(
            (outcome.offset[0] + 4.0).abs() < 1.0e-4,
            "{:?}",
            outcome.offset
        );
        let guide = outcome.guides.first().expect("vertical guide");
        assert_eq!(guide.axis, SnapGuideAxis::Vertical);
        assert!((guide.position - 100.0).abs() < 1.0e-4);
        // 辅助线跨越两个图层的纵向并集。
        assert_eq!(guide.start, 0.0);
        assert_eq!(guide.end, 300.0);
    }

    #[test]
    fn centers_align_when_edges_are_far() {
        // 拖动图层中心 150，目标中心 152 → 中心吸附 +2。
        let dragged = rect([100.0, 0.0], [200.0, 100.0]);
        let others = [candidate(1, [52.0, 500.0], [252.0, 600.0])];
        let outcome = snap_move(dragged, &others, [0.0, 0.0], config());
        assert!(
            (outcome.offset[0] - 2.0).abs() < 1.0e-4,
            "{:?}",
            outcome.offset
        );
        assert!(
            outcome
                .guides
                .iter()
                .any(|guide| guide.axis == SnapGuideAxis::Vertical
                    && (guide.position - 152.0).abs() < 1.0e-4)
        );
    }

    #[test]
    fn snap_is_skipped_beyond_threshold() {
        let dragged = rect([120.0, 0.0], [220.0, 100.0]);
        let others = [candidate(1, [100.0, 500.0], [200.0, 600.0])];
        let outcome = snap_move(dragged, &others, [3.0, 4.0], config());
        assert_eq!(outcome.offset, [3.0, 4.0], "超出阈值不得吸附");
        assert!(outcome.guides.is_empty());
    }

    #[test]
    fn raw_offset_is_kept_and_snap_correction_is_additive() {
        let dragged = rect([0.0, 0.0], [100.0, 100.0]);
        let others = [candidate(1, [200.0, 300.0], [300.0, 400.0])];
        // 拖动 +196 后左边落在 196，距 200 差 4 → 吸附 +4。
        let outcome = snap_move(dragged, &others, [196.0, 297.0], config());
        assert!(
            (outcome.offset[0] - 200.0).abs() < 1.0e-4,
            "{:?}",
            outcome.offset
        );
        assert!(
            (outcome.offset[1] - 300.0).abs() < 1.0e-4,
            "{:?}",
            outcome.offset
        );
        assert!(
            outcome
                .guides
                .iter()
                .any(|g| g.axis == SnapGuideAxis::Horizontal)
        );
    }

    #[test]
    fn equal_spacing_between_two_neighbors_emits_cyan_guides() {
        // 左邻居 x∈[0,100]，右邻居 x∈[300,400]；拖动图层宽度 100，落在中间 x∈[150,250]。
        let dragged = rect([150.0, 0.0], [250.0, 100.0]);
        let others = [
            candidate(1, [0.0, 0.0], [100.0, 100.0]),
            candidate(2, [300.0, 0.0], [400.0, 100.0]),
        ];
        let outcome = snap_move(dragged, &others, [0.0, 0.0], config());
        assert!(outcome.equal_spacing, "左右间距相等应命中等间距吸附");
        assert_eq!(outcome.spacing_guides.len(), 2, "两段间距各一条辅助线");
        let positions: Vec<f32> = outcome
            .spacing_guides
            .iter()
            .map(|guide| guide.position)
            .collect();
        assert!(
            positions.contains(&125.0),
            "左间距中点 125，实际 {positions:?}"
        );
        assert!(
            positions.contains(&275.0),
            "右间距中点 275，实际 {positions:?}"
        );
    }

    #[test]
    fn unequal_spacing_is_not_reported() {
        let dragged = rect([150.0, 0.0], [250.0, 100.0]);
        let others = [
            candidate(1, [0.0, 0.0], [100.0, 100.0]),
            candidate(2, [330.0, 0.0], [430.0, 100.0]),
        ];
        let outcome = snap_move(dragged, &others, [0.0, 0.0], config());
        assert!(!outcome.equal_spacing);
        assert!(outcome.spacing_guides.is_empty());
    }

    #[test]
    fn resize_snaps_only_moving_edges() {
        let dragged = rect([100.0, 100.0], [197.0, 200.0]);
        let others = [candidate(1, [300.0, 0.0], [400.0, 400.0])];
        // 只拖动右边：右边 197 距 300 超出阈值 → 不吸附；把阈值放宽后应吸附到 300。
        let (rect, outcome) = snap_resize(dragged, [false, false, true, false], &others, config());
        assert_eq!(rect, dragged);
        assert!(outcome.guides.is_empty());

        let wide = SnapConfig {
            threshold_world: 120.0,
            spacing_tolerance: 1.0,
        };
        let (rect, outcome) = snap_resize(dragged, [false, false, true, false], &others, wide);
        assert_eq!(rect.max[0], 300.0);
        assert_eq!(rect.min[0], 100.0, "未拖动的边不得改变");
        assert_eq!(outcome.guides.len(), 1);
        assert_eq!(outcome.guides[0].axis, SnapGuideAxis::Vertical);
    }

    #[test]
    fn resize_never_collapses_the_rect() {
        let dragged = rect([100.0, 0.0], [200.0, 100.0]);
        let others = [candidate(1, [200.0, 0.0], [300.0, 100.0])];
        // 右边已经对齐 200，左边吸附到 200 会把宽度压成 0 → 必须拒绝。
        let (rect, _) = snap_resize(dragged, [true, false, false, false], &others, config());
        assert_eq!(rect.min[0], 100.0);
        assert!(rect.width() > 0.0);
    }
}
