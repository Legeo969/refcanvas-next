//! 序列卡片悬停搓帧（Scrubbing）的位置映射。
//!
//! 按指针相对卡片宽度的横向比例映射目标帧号，纯数学、与 egui 解耦。

/// 由指针相对卡片左边的横向偏移映射目标帧下标（`0..frame_count`）。
///
/// - 指针在卡片左边缘 -> 首帧；
/// - 指针在卡片右边缘 -> 末帧；
/// - 越界坐标会被夹紧；`frame_count == 0` 或卡片宽度非法时返回 `None`。
pub fn scrub_frame_index(relative_x: f32, card_width: f32, frame_count: u32) -> Option<u32> {
    if frame_count == 0 || !card_width.is_finite() || card_width <= 0.0 {
        return None;
    }
    if !relative_x.is_finite() {
        return None;
    }
    let ratio = (relative_x / card_width).clamp(0.0, 1.0);
    let index = (ratio * frame_count as f32).floor() as u32;
    Some(index.min(frame_count - 1))
}

/// 由帧下标反算进度位置（`0.0..=1.0`），用于绘制搓帧指示条。
pub fn scrub_position(frame_index: u32, frame_count: u32) -> f32 {
    if frame_count <= 1 {
        return 0.0;
    }
    let index = frame_index.min(frame_count - 1) as f32;
    index / (frame_count - 1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_scrub_maps_edges_and_center() {
        assert_eq!(scrub_frame_index(0.0, 200.0, 120), Some(0));
        assert_eq!(scrub_frame_index(199.9, 200.0, 120), Some(119));
        assert_eq!(scrub_frame_index(200.0, 200.0, 120), Some(119));
        assert_eq!(scrub_frame_index(100.0, 200.0, 120), Some(60));
    }

    #[test]
    fn drawer_scrub_clamps_out_of_range_pointer() {
        assert_eq!(scrub_frame_index(-50.0, 200.0, 24), Some(0));
        assert_eq!(scrub_frame_index(999.0, 200.0, 24), Some(23));
        assert_eq!(scrub_frame_index(f32::NAN, 200.0, 24), None);
    }

    #[test]
    fn drawer_scrub_rejects_degenerate_inputs() {
        assert_eq!(scrub_frame_index(10.0, 200.0, 0), None);
        assert_eq!(scrub_frame_index(10.0, 0.0, 10), None);
        assert_eq!(scrub_frame_index(10.0, -5.0, 10), None);
    }

    #[test]
    fn drawer_scrub_position_spans_zero_to_one() {
        assert_eq!(scrub_position(0, 1), 0.0);
        assert_eq!(scrub_position(0, 11), 0.0);
        assert!((scrub_position(5, 11) - 0.5).abs() < 1.0e-6);
        assert!((scrub_position(10, 11) - 1.0).abs() < 1.0e-6);
        assert!((scrub_position(999, 11) - 1.0).abs() < 1.0e-6);
    }
}
