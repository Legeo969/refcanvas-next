//! 无限画布相机：屏幕/世界坐标映射、光标锚定缩放与双阻尼模式。
//!
//! 坐标约定（与 [`refcanvas_core::CameraTransform`] 一致）：
//! - `pan` 是「视口中心对应的世界坐标」（世界像素）；
//! - `zoom` 是「世界 -> 屏幕」的缩放倍率；
//! - `viewport` 是视口尺寸（逻辑像素 `[宽, 高]`）。
//!
//! 映射公式：`screen = (world - pan) * zoom + viewport / 2`。
//! 内部所有运算使用 `f64`，仅在对外的 [`CameraTransform`] 边界转换为 `f32`。

use refcanvas_core::{CameraDampingMode, CameraTransform};

/// 最小缩放倍率（1 世界像素 = 0.01 屏幕像素）。
pub const MIN_ZOOM: f32 = 0.01;
/// 最大缩放倍率（1 世界像素 = 256 屏幕像素）。
pub const MAX_ZOOM: f32 = 256.0;

/// 弹簧刚度（临界阻尼 ω ≈ 13.4 rad/s，约 0.3s 收敛）。
const SPRING_STIFFNESS: f64 = 180.0;
/// 弹簧阻尼系数（`2 * sqrt(SPRING_STIFFNESS)` 附近，接近临界阻尼）。
const SPRING_DAMPING: f64 = 26.0;
/// 单帧最大积分步长（防止卡顿后弹簧发散）。
const MAX_DT: f64 = 0.1;

/// 无限画布相机。
#[derive(Debug, Clone)]
pub struct Camera {
    mode: CameraDampingMode,
    target_pan: [f64; 2],
    target_log_zoom: f64,
    current_pan: [f64; 2],
    current_log_zoom: f64,
    pan_velocity: [f64; 2],
    zoom_velocity: f64,
    viewport: [f64; 2],
}

impl Default for Camera {
    fn default() -> Self {
        Self::new([1280.0, 720.0])
    }
}

impl Camera {
    /// 创建默认相机（`pan = [0, 0]`、`zoom = 1.0`）。
    pub fn new(viewport: [f32; 2]) -> Self {
        Self {
            mode: CameraDampingMode::SpringSmooth,
            target_pan: [0.0, 0.0],
            target_log_zoom: 0.0,
            current_pan: [0.0, 0.0],
            current_log_zoom: 0.0,
            pan_velocity: [0.0, 0.0],
            zoom_velocity: 0.0,
            viewport: [viewport[0] as f64, viewport[1] as f64],
        }
    }

    /// 更新视口尺寸（逻辑像素）。
    pub fn set_viewport(&mut self, viewport: [f32; 2]) {
        self.viewport = [viewport[0].max(1.0) as f64, viewport[1].max(1.0) as f64];
    }

    /// 当前视口尺寸（逻辑像素）。
    pub fn viewport(&self) -> [f32; 2] {
        [self.viewport[0] as f32, self.viewport[1] as f32]
    }

    /// 当前阻尼模式。
    pub fn mode(&self) -> CameraDampingMode {
        self.mode
    }

    /// 切换阻尼模式；切到 [`CameraDampingMode::InstantZeroDamping`] 时立即对齐目标值。
    pub fn set_mode(&mut self, mode: CameraDampingMode) {
        self.mode = mode;
        if mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
        }
    }

    /// 当前（用于渲染的）平移量。
    pub fn pan(&self) -> [f32; 2] {
        [self.current_pan[0] as f32, self.current_pan[1] as f32]
    }

    /// 当前（用于渲染的）缩放倍率。
    pub fn zoom(&self) -> f32 {
        self.current_log_zoom.exp() as f32
    }

    /// 目标平移量（阻尼动画终点）。
    pub fn target_pan(&self) -> [f32; 2] {
        [self.target_pan[0] as f32, self.target_pan[1] as f32]
    }

    /// 目标缩放倍率（阻尼动画终点）。
    pub fn target_zoom(&self) -> f32 {
        self.target_log_zoom.exp() as f32
    }

    /// 生成冻结契约中的相机快照。
    pub fn transform(&self) -> CameraTransform {
        CameraTransform {
            pan: self.pan(),
            zoom: self.zoom(),
            viewport: self.viewport(),
        }
    }

    /// 是否仍在向目标值收敛（可用于按需重绘）。
    pub fn is_animating(&self) -> bool {
        let pan_eps = 1.0e-3;
        let log_zoom_eps = 1.0e-4;
        (self.target_pan[0] - self.current_pan[0]).abs() > pan_eps
            || (self.target_pan[1] - self.current_pan[1]).abs() > pan_eps
            || (self.target_log_zoom - self.current_log_zoom).abs() > log_zoom_eps
    }

    /// 视口左上角与右下角对应的世界坐标（世界 AABB）。
    pub fn visible_world_rect(&self) -> ([f32; 2], [f32; 2]) {
        let min = self.screen_to_world([0.0, 0.0]);
        let max = self.screen_to_world(self.viewport());
        (min, max)
    }

    /// 世界坐标 -> 屏幕坐标。
    pub fn world_to_screen(&self, world: [f32; 2]) -> [f32; 2] {
        let s = self.world_to_screen_f64([world[0] as f64, world[1] as f64]);
        [s[0] as f32, s[1] as f32]
    }

    /// 屏幕坐标 -> 世界坐标。
    pub fn screen_to_world(&self, screen: [f32; 2]) -> [f32; 2] {
        let w = self.screen_to_world_f64([screen[0] as f64, screen[1] as f64]);
        [w[0] as f32, w[1] as f32]
    }

    /// 按屏幕像素增量拖拽平移（内容跟随光标移动）。
    pub fn pan_by_screen_delta(&mut self, delta: [f32; 2]) {
        let zoom = self.target_log_zoom.exp();
        self.target_pan[0] -= delta[0] as f64 / zoom;
        self.target_pan[1] -= delta[1] as f64 / zoom;
        if self.mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
        }
    }

    /// 以屏幕坐标 `screen` 为锚点缩放：缩放前后光标指向的世界点保持不动。
    pub fn zoom_at_screen(&mut self, screen: [f32; 2], factor: f32) {
        let factor = factor as f64;
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let screen = [screen[0] as f64, screen[1] as f64];
        let world = self.target_screen_to_world_f64(screen);
        let min_log = (MIN_ZOOM as f64).ln();
        let max_log = (MAX_ZOOM as f64).ln();
        self.target_log_zoom = (self.target_log_zoom + factor.ln()).clamp(min_log, max_log);
        let zoom = self.target_log_zoom.exp();
        self.target_pan = [
            world[0] - (screen[0] - self.viewport[0] * 0.5) / zoom,
            world[1] - (screen[1] - self.viewport[1] * 0.5) / zoom,
        ];
        if self.mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
        }
    }

    /// 让世界 AABB 居中并自适应视口（保留 `margin` 比例边距）。
    pub fn focus_world_rect(&mut self, min: [f32; 2], max: [f32; 2], margin: f32) {
        let margin = (margin as f64).clamp(0.1, 1.0);
        let w = (max[0] as f64 - min[0] as f64).abs().max(1.0);
        let h = (max[1] as f64 - min[1] as f64).abs().max(1.0);
        let fit_zoom = (self.viewport[0] / w).min(self.viewport[1] / h) * margin;
        let min_log = (MIN_ZOOM as f64).ln();
        let max_log = (MAX_ZOOM as f64).ln();
        self.target_log_zoom = fit_zoom
            .clamp(MIN_ZOOM as f64, MAX_ZOOM as f64)
            .ln()
            .clamp(min_log, max_log);
        self.target_pan = [
            (min[0] as f64 + max[0] as f64) * 0.5,
            (min[1] as f64 + max[1] as f64) * 0.5,
        ];
        if self.mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
        }
    }

    /// 回到默认视图（世界原点居中、缩放 100%）。
    pub fn reset(&mut self) {
        self.target_pan = [0.0, 0.0];
        self.target_log_zoom = 0.0;
        if self.mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
        }
    }

    /// 立即跳转到指定世界坐标与缩放倍率（用于恢复已保存的工作区视角）。
    pub fn jump_to(&mut self, pan: [f32; 2], zoom: f32) {
        self.target_pan = [pan[0] as f64, pan[1] as f64];
        self.target_log_zoom = (zoom.clamp(MIN_ZOOM, MAX_ZOOM) as f64).ln();
        self.snap_to_target();
    }

    /// 推进一帧：按当前阻尼模式让当前值向目标值收敛。
    pub fn step(&mut self, dt: f32) {
        if self.mode == CameraDampingMode::InstantZeroDamping {
            self.snap_to_target();
            return;
        }
        let dt = (dt as f64).clamp(0.0, MAX_DT);
        if dt <= 0.0 {
            return;
        }
        for axis in [0usize, 1] {
            spring_step(
                &mut self.current_pan[axis],
                &mut self.pan_velocity[axis],
                self.target_pan[axis],
                SPRING_STIFFNESS,
                SPRING_DAMPING,
                dt,
            );
        }
        spring_step(
            &mut self.current_log_zoom,
            &mut self.zoom_velocity,
            self.target_log_zoom,
            SPRING_STIFFNESS,
            SPRING_DAMPING,
            dt,
        );
    }

    fn snap_to_target(&mut self) {
        self.current_pan = self.target_pan;
        self.current_log_zoom = self.target_log_zoom;
        self.pan_velocity = [0.0, 0.0];
        self.zoom_velocity = 0.0;
    }

    fn world_to_screen_f64(&self, world: [f64; 2]) -> [f64; 2] {
        let zoom = self.current_log_zoom.exp();
        [
            (world[0] - self.current_pan[0]) * zoom + self.viewport[0] * 0.5,
            (world[1] - self.current_pan[1]) * zoom + self.viewport[1] * 0.5,
        ]
    }

    fn screen_to_world_f64(&self, screen: [f64; 2]) -> [f64; 2] {
        let zoom = self.current_log_zoom.exp();
        [
            (screen[0] - self.viewport[0] * 0.5) / zoom + self.current_pan[0],
            (screen[1] - self.viewport[1] * 0.5) / zoom + self.current_pan[1],
        ]
    }

    /// 以目标值（而非当前弹簧值）做屏幕 -> 世界映射，保证连续滚轮缩放可组合。
    fn target_screen_to_world_f64(&self, screen: [f64; 2]) -> [f64; 2] {
        let zoom = self.target_log_zoom.exp();
        [
            (screen[0] - self.viewport[0] * 0.5) / zoom + self.target_pan[0],
            (screen[1] - self.viewport[1] * 0.5) / zoom + self.target_pan[1],
        ]
    }
}

fn spring_step(
    current: &mut f64,
    velocity: &mut f64,
    target: f64,
    stiffness: f64,
    damping: f64,
    dt: f64,
) {
    let accel = (target - *current) * stiffness - *velocity * damping;
    *velocity += accel * dt;
    *current += *velocity * dt;
    if (target - *current).abs() < 1.0e-4 && velocity.abs() < 1.0e-4 {
        *current = target;
        *velocity = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, tolerance: f32, what: &str) {
        let diff = (actual - expected).abs();
        assert!(
            diff < tolerance,
            "{what}: actual={actual}, expected={expected}, diff={diff} >= {tolerance}"
        );
    }

    #[test]
    fn screen_world_roundtrip_error_below_1e_4() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);

        for pan in [[0.0_f32, 0.0], [-50.0, 25.0], [40.0, -30.0]] {
            for zoom in [1.0_f32, 1.5, 2.0, 4.0] {
                camera.target_pan = [pan[0] as f64, pan[1] as f64];
                camera.target_log_zoom = (zoom as f64).ln();
                camera.snap_to_target();

                for world in [
                    [0.0_f32, 0.0],
                    [-300.0, 220.0],
                    [300.0, -180.0],
                    [123.5, 67.25],
                ] {
                    let screen = camera.world_to_screen(world);
                    let back = camera.screen_to_world(screen);
                    assert_close(back[0], world[0], 1.0e-4, "world x roundtrip");
                    assert_close(back[1], world[1], 1.0e-4, "world y roundtrip");
                }

                for screen in [
                    [0.0_f32, 0.0],
                    [640.0, 360.0],
                    [1279.0, 719.0],
                    [321.0, 654.0],
                ] {
                    let world = camera.screen_to_world(screen);
                    let back = camera.world_to_screen(world);
                    assert_close(back[0], screen[0], 1.0e-4, "screen x roundtrip");
                    assert_close(back[1], screen[1], 1.0e-4, "screen y roundtrip");
                }
            }
        }
    }

    #[test]
    fn internal_f64_roundtrip_is_exact_over_wide_range() {
        let mut camera = Camera::new([2560.0, 1440.0]);
        for pan in [[0.0_f64, 0.0], [-12345.5, 9876.25]] {
            for zoom in [0.01_f64, 0.37, 1.0, 7.5, 256.0] {
                camera.target_pan = pan;
                camera.target_log_zoom = zoom.ln();
                camera.snap_to_target();

                for world in [[0.0_f64, 0.0], [-1.0e5, 2.5e4], [1234.5678, -8765.4321]] {
                    let screen = camera.world_to_screen_f64(world);
                    let back = camera.screen_to_world_f64(screen);
                    assert!(
                        (back[0] - world[0]).abs() < 1.0e-6,
                        "x: {back:?} vs {world:?}"
                    );
                    assert!(
                        (back[1] - world[1]).abs() < 1.0e-6,
                        "y: {back:?} vs {world:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn zoom_at_cursor_keeps_world_point_under_cursor() {
        let mut camera = Camera::new([1920.0, 1080.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);

        let cursor = [1310.0_f32, 240.0];
        let anchor_world = camera.screen_to_world(cursor);

        for factor in [1.25_f32, 1.25, 0.8, 3.0, 0.5] {
            camera.zoom_at_screen(cursor, factor);
            let after = camera.screen_to_world(cursor);
            assert_close(after[0], anchor_world[0], 1.0e-3, "anchor world x");
            assert_close(after[1], anchor_world[1], 1.0e-3, "anchor world y");
        }
    }

    #[test]
    fn zoom_is_clamped_to_supported_range() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        for _ in 0..200 {
            camera.zoom_at_screen([640.0, 360.0], 1.5);
        }
        assert_close(camera.zoom(), MAX_ZOOM, 1.0e-2, "max zoom");
        for _ in 0..400 {
            camera.zoom_at_screen([640.0, 360.0], 0.5);
        }
        assert_close(camera.zoom(), MIN_ZOOM, 1.0e-4, "min zoom");
    }

    #[test]
    fn spring_mode_converges_to_target_without_overshoot_divergence() {
        let mut camera = Camera::new([1280.0, 720.0]);
        assert_eq!(camera.mode(), CameraDampingMode::SpringSmooth);
        camera.pan_by_screen_delta([240.0, -120.0]);
        camera.zoom_at_screen([640.0, 360.0], 2.0);

        // 弹簧模式下不会瞬移。
        assert!(
            camera.is_animating(),
            "camera should be animating right after input"
        );
        let pan_after_input = camera.pan();
        assert!(
            (pan_after_input[0] - camera.target_pan()[0]).abs() > 1.0,
            "pan should lag behind target"
        );

        for _ in 0..240 {
            camera.step(1.0 / 60.0);
        }
        assert!(
            !camera.is_animating(),
            "camera should settle within 4 seconds"
        );
        assert_close(
            camera.pan()[0],
            camera.target_pan()[0],
            1.0e-2,
            "pan x settled",
        );
        assert_close(
            camera.pan()[1],
            camera.target_pan()[1],
            1.0e-2,
            "pan y settled",
        );
        assert_close(camera.zoom(), camera.target_zoom(), 1.0e-3, "zoom settled");
    }

    #[test]
    fn instant_mode_applies_input_immediately() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        camera.pan_by_screen_delta([100.0, 0.0]);
        assert_close(
            camera.pan()[0],
            camera.target_pan()[0],
            1.0e-6,
            "pan applied instantly",
        );
        camera.step(1.0 / 60.0);
        assert!(!camera.is_animating());
    }

    #[test]
    fn switching_to_instant_snaps_to_target() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.pan_by_screen_delta([300.0, 0.0]);
        assert!(camera.is_animating());
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        assert!(!camera.is_animating());
        assert_close(camera.pan()[0], camera.target_pan()[0], 1.0e-6, "snapped");
    }

    #[test]
    fn focus_world_rect_centers_and_fits_rect() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        let min = [-400.0_f32, -200.0];
        let max = [600.0_f32, 300.0];
        camera.focus_world_rect(min, max, 0.9);

        let center = camera.world_to_screen([100.0, 50.0]);
        assert_close(center[0], 640.0, 1.0e-2, "rect center x at viewport center");
        assert_close(center[1], 360.0, 1.0e-2, "rect center y at viewport center");

        let top_left = camera.world_to_screen(min);
        let bottom_right = camera.world_to_screen(max);
        assert!(
            top_left[0] >= 0.0 && top_left[1] >= 0.0,
            "rect fits inside viewport"
        );
        assert!(
            bottom_right[0] <= 1280.0 && bottom_right[1] <= 720.0,
            "rect fits inside viewport"
        );
    }

    #[test]
    fn reset_restores_identity_view() {
        let mut camera = Camera::new([1280.0, 720.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        camera.pan_by_screen_delta([500.0, 500.0]);
        camera.zoom_at_screen([100.0, 100.0], 4.0);
        camera.reset();
        assert_close(camera.pan()[0], 0.0, 1.0e-6, "pan reset");
        assert_close(camera.pan()[1], 0.0, 1.0e-6, "pan reset");
        assert_close(camera.zoom(), 1.0, 1.0e-6, "zoom reset");
    }

    #[test]
    fn visible_world_rect_matches_viewport_corners() {
        let mut camera = Camera::new([800.0, 600.0]);
        camera.set_mode(CameraDampingMode::InstantZeroDamping);
        camera.zoom_at_screen([400.0, 300.0], 2.0);
        let (min, max) = camera.visible_world_rect();
        assert_close(max[0] - min[0], 400.0, 1.0e-2, "visible width");
        assert_close(max[1] - min[1], 300.0, 1.0e-2, "visible height");
        assert_close(min[0], -200.0, 1.0e-2, "visible min x");
        assert_close(min[1], -150.0, 1.0e-2, "visible min y");
    }
}
