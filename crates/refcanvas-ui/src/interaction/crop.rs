//! 无模式裁切（按住 `C` 拖拽）：直接更新 `BoardItem` 裁切 UV，支持无损还原（M4-T1）。
//!
//! 裁切只改 `crop_uv = [u0, v0, u1, v1]`，**从不改写磁盘上的源图像**；
//! [`CropSession`] 始终保留进入裁切前的原始 UV，因此 `Esc` / 取消可逐位无损还原。

use refcanvas_core::BoardItemId;

/// 裁切后的最小跨度（UV 归一化，约 2% 画面），避免拖出零面积矩形。
pub const MIN_CROP_SPAN: f32 = 0.02;

/// 完整未裁切的 UV。
pub const FULL_CROP_UV: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// 把 UV 夹紧到 `[0, 1]` 且保证最小跨度。
pub fn clamp_crop_uv(uv: [f32; 4]) -> [f32; 4] {
    let mut u0 = uv[0].clamp(0.0, 1.0);
    let mut v0 = uv[1].clamp(0.0, 1.0);
    let mut u1 = uv[2].clamp(0.0, 1.0);
    let mut v1 = uv[3].clamp(0.0, 1.0);
    if u1 < u0 {
        std::mem::swap(&mut u0, &mut u1);
    }
    if v1 < v0 {
        std::mem::swap(&mut v0, &mut v1);
    }
    if u1 - u0 < MIN_CROP_SPAN {
        let center = (u0 + u1) * 0.5;
        u0 = (center - MIN_CROP_SPAN * 0.5).clamp(0.0, 1.0 - MIN_CROP_SPAN);
        u1 = (u0 + MIN_CROP_SPAN).min(1.0);
    }
    if v1 - v0 < MIN_CROP_SPAN {
        let center = (v0 + v1) * 0.5;
        v0 = (center - MIN_CROP_SPAN * 0.5).clamp(0.0, 1.0 - MIN_CROP_SPAN);
        v1 = (v0 + MIN_CROP_SPAN).min(1.0);
    }
    [u0, v0, u1, v1]
}

/// 由拖拽起点 / 终点（条目本地 UV）与基准裁切求交，得到新的裁切 UV。
pub fn crop_uv_from_marquee(base: [f32; 4], from_uv: [f32; 2], to_uv: [f32; 2]) -> [f32; 4] {
    let base = clamp_crop_uv(base);
    let min_u = from_uv[0].min(to_uv[0]).clamp(0.0, 1.0);
    let max_u = from_uv[0].max(to_uv[0]).clamp(0.0, 1.0);
    let min_v = from_uv[1].min(to_uv[1]).clamp(0.0, 1.0);
    let max_v = from_uv[1].max(to_uv[1]).clamp(0.0, 1.0);
    clamp_crop_uv([
        base[0].max(min_u),
        base[1].max(min_v),
        base[2].min(max_u),
        base[3].min(max_v),
    ])
}

/// 一次裁切会话：保存原始 UV 以便无损还原。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CropSession {
    item: Option<BoardItemId>,
    original: [f32; 4],
    current: [f32; 4],
    active: bool,
}

impl CropSession {
    /// 创建空闲会话。
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否正在裁切。
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 当前裁切目标条目。
    pub fn item(&self) -> Option<BoardItemId> {
        self.item
    }

    /// 进入裁切前的原始 UV（无损还原的基准）。
    pub fn original(&self) -> [f32; 4] {
        self.original
    }

    /// 当前生效的裁切 UV。
    pub fn current(&self) -> [f32; 4] {
        self.current
    }

    /// 开始一次裁切（`base` 为该条目当前 UV）。
    pub fn begin(&mut self, item: BoardItemId, base: [f32; 4]) {
        let base = clamp_crop_uv(base);
        self.item = Some(item);
        self.original = base;
        self.current = base;
        self.active = true;
    }

    /// 拖拽中：按本地 UV 框更新裁切，返回新的裁切 UV。
    pub fn update(&mut self, from_uv: [f32; 2], to_uv: [f32; 2]) -> [f32; 4] {
        if !self.active {
            return self.current;
        }
        self.current = crop_uv_from_marquee(self.original, from_uv, to_uv);
        self.current
    }

    /// 结束裁切并提交（返回目标条目与最终 UV）。
    pub fn commit(&mut self) -> Option<(BoardItemId, [f32; 4])> {
        if !self.active {
            return None;
        }
        let result = self.item.map(|item| (item, self.current));
        self.active = false;
        self.item = None;
        result
    }

    /// 取消裁切并**无损还原**（返回目标条目与原始 UV）。
    pub fn cancel(&mut self) -> Option<(BoardItemId, [f32; 4])> {
        if !self.active {
            return None;
        }
        self.current = self.original;
        let result = self.item.map(|item| (item, self.original));
        self.active = false;
        self.item = None;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marquee_intersects_base_and_clamps() {
        let base = FULL_CROP_UV;
        let uv = crop_uv_from_marquee(base, [0.2, 0.3], [0.8, 0.9]);
        assert!((uv[0] - 0.2).abs() < 1.0e-6);
        assert!((uv[1] - 0.3).abs() < 1.0e-6);
        assert!((uv[2] - 0.8).abs() < 1.0e-6);
        assert!((uv[3] - 0.9).abs() < 1.0e-6);

        // 反向拖拽（右下到左上）结果相同。
        let reversed = crop_uv_from_marquee(base, [0.8, 0.9], [0.2, 0.3]);
        assert_eq!(uv, reversed);
    }

    #[test]
    fn marquee_cannot_escape_previous_crop() {
        let base = [0.25, 0.25, 0.75, 0.75];
        // 拖出比基准更大的框 → 结果仍被基准裁掉。
        let uv = crop_uv_from_marquee(base, [0.0, 0.0], [1.0, 1.0]);
        assert_eq!(uv, base);
        // 与基准部分相交。
        let uv = crop_uv_from_marquee(base, [0.5, 0.5], [1.0, 1.0]);
        assert!((uv[0] - 0.5).abs() < 1.0e-6);
        assert!((uv[2] - 0.75).abs() < 1.0e-6);
    }

    #[test]
    fn tiny_marquee_keeps_minimum_span() {
        let uv = crop_uv_from_marquee(FULL_CROP_UV, [0.5, 0.5], [0.5, 0.5]);
        assert!(uv[2] - uv[0] >= MIN_CROP_SPAN - 1.0e-6);
        assert!(uv[3] - uv[1] >= MIN_CROP_SPAN - 1.0e-6);
        // 落在画面边界上的极小框也必须留在 [0,1] 内。
        let edge = crop_uv_from_marquee(FULL_CROP_UV, [1.0, 1.0], [1.0, 1.0]);
        assert!(edge[2] <= 1.0 && edge[3] <= 1.0);
        assert!(edge[0] >= 0.0 && edge[1] >= 0.0);
    }

    #[test]
    fn clamp_crop_uv_normalizes_inverted_and_out_of_range() {
        let uv = clamp_crop_uv([0.9, 0.8, 0.1, -0.5]);
        assert!(uv[0] < uv[2], "u 方向应被交换为升序");
        assert!(uv[1] < uv[3], "v 方向应被交换为升序");
        assert!(uv.iter().all(|value| (0.0..=1.0).contains(value)));
    }

    #[test]
    fn session_commit_applies_and_cancel_restores_losslessly() {
        let mut session = CropSession::new();
        assert!(!session.is_active());
        assert_eq!(session.commit(), None);

        session.begin(BoardItemId(7), [0.0, 0.0, 1.0, 1.0]);
        assert!(session.is_active());
        assert_eq!(session.item(), Some(BoardItemId(7)));
        let updated = session.update([0.1, 0.1], [0.6, 0.6]);
        assert_eq!(session.current(), updated);
        let (item, uv) = session.commit().expect("commit");
        assert_eq!(item, BoardItemId(7));
        assert!((uv[2] - 0.6).abs() < 1.0e-6);
        assert!(!session.is_active(), "提交后会话结束");

        // 第二次裁切：取消必须逐位还原到进入裁切前的 UV。
        let base = uv;
        session.begin(BoardItemId(7), base);
        session.update([0.2, 0.2], [0.3, 0.3]);
        assert_ne!(session.current(), base);
        let (_, restored) = session.cancel().expect("cancel");
        assert_eq!(restored, base, "取消裁切必须无损还原");
        assert_eq!(session.current(), base);
        assert!(!session.is_active());
    }

    #[test]
    fn update_before_begin_is_a_noop() {
        let mut session = CropSession::new();
        assert_eq!(session.update([0.0, 0.0], [0.5, 0.5]), [0.0, 0.0, 0.0, 0.0]);
        assert!(!session.is_active());
        assert_eq!(session.cancel(), None);
    }
}
