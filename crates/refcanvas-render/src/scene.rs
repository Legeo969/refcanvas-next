//! 场景展开：把白板条目按相机与 LOD 展开为绘制请求与待请求纹理键（纯 CPU 逻辑，可单测）。

use refcanvas_core::{AssetId, BoardItemId, CameraTransform};

use crate::lod::{LodLevel, TILE_SIZE, TextureKey, choose_lod, tile_grid, tile_source_rect};
use crate::renderer::ItemDrawRequest;

/// 待渲染的条目（`scale` 为世界空间缩放倍率：`1.0` 表示 1 图像像素 = 1 世界单位）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneItem {
    /// 条目标识。
    pub item_id: BoardItemId,
    /// 引用资产。
    pub asset: AssetId,
    /// 中心点（世界坐标）。
    pub position: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`。
    pub crop_uv: [f32; 4],
    /// 透明度。
    pub opacity: f32,
    /// 原始图像像素尺寸。
    pub natural_size: [u32; 2],
}

/// 相机可见的世界 AABB。
pub fn visible_world_rect(camera: &CameraTransform) -> ([f32; 2], [f32; 2]) {
    let zoom = camera.zoom.max(1.0e-6);
    let half = [
        camera.viewport[0] * 0.5 / zoom,
        camera.viewport[1] * 0.5 / zoom,
    ];
    (
        [camera.pan[0] - half[0], camera.pan[1] - half[1]],
        [camera.pan[0] + half[0], camera.pan[1] + half[1]],
    )
}

/// 两个 AABB 是否相交。
pub fn aabb_intersects(a_min: [f32; 2], a_max: [f32; 2], b_min: [f32; 2], b_max: [f32; 2]) -> bool {
    a_max[0] > b_min[0] && a_min[0] < b_max[0] && a_max[1] > b_min[1] && a_min[1] < b_max[1]
}

/// 条目的世界 AABB（含旋转）。
pub fn item_world_aabb(item: &SceneItem) -> ([f32; 2], [f32; 2]) {
    let w = item.natural_size[0] as f32 * item.scale[0].abs();
    let h = item.natural_size[1] as f32 * item.scale[1].abs();
    let (sin, cos) = item.rotation.sin_cos();
    let hw = (w * 0.5 * cos).abs() + (h * 0.5 * sin).abs();
    let hh = (w * 0.5 * sin).abs() + (h * 0.5 * cos).abs();
    (
        [item.position[0] - hw, item.position[1] - hh],
        [item.position[0] + hw, item.position[1] + hh],
    )
}

/// 仿色渲染设置（M3-T5：按 `M` 键原地仿色分屏）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorRenderSettings {
    /// 是否启用 3D LUT 仿色。
    pub lut_enabled: bool,
    /// 仿色强度 `0.0..=1.0`。
    pub lut_strength: f32,
    /// 分屏线（屏幕逻辑像素 x）：左侧原图、右侧 LUT；`None` 表示不分屏。
    pub split_x: Option<f32>,
}

impl Default for ColorRenderSettings {
    fn default() -> Self {
        Self {
            lut_enabled: false,
            lut_strength: 1.0,
            split_x: None,
        }
    }
}

impl ColorRenderSettings {
    /// 启用仿色（可带分屏线）。
    pub fn enabled(lut_strength: f32, split_x: Option<f32>) -> Self {
        Self {
            lut_enabled: true,
            lut_strength: lut_strength.clamp(0.0, 1.0),
            split_x,
        }
    }
}

/// 把条目按当前 LOD 展开为绘制请求（分块档位展开为多个 Tile Quad）。
///
/// 默认不启用仿色，等价于 `build_draw_requests_with_color(items, camera, &ColorRenderSettings::default())`。
pub fn build_draw_requests(items: &[SceneItem], camera: &CameraTransform) -> Vec<ItemDrawRequest> {
    build_draw_requests_with_color(items, camera, &ColorRenderSettings::default())
}

/// 同 [`build_draw_requests`]，但带上 3D LUT 仿色与分屏参数。
pub fn build_draw_requests_with_color(
    items: &[SceneItem],
    camera: &CameraTransform,
    color: &ColorRenderSettings,
) -> Vec<ItemDrawRequest> {
    let view = visible_world_rect(camera);
    let mut out = Vec::new();
    for item in items {
        if item.natural_size[0] == 0 || item.natural_size[1] == 0 {
            continue;
        }
        let (imin, imax) = item_world_aabb(item);
        if !aabb_intersects(imin, imax, view.0, view.1) {
            continue;
        }
        let lut_strength = if color.lut_enabled {
            color.lut_strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match choose_lod(item.natural_size, item.scale, camera.zoom) {
            LodLevel::Thumbnail(edge) => out.push(ItemDrawRequest {
                position: item.position,
                rotation: item.rotation,
                scale: item.scale,
                crop_uv: item.crop_uv,
                opacity: item.opacity,
                natural_size: item.natural_size,
                texture: TextureKey::Thumbnail {
                    asset: item.asset,
                    edge,
                },
                lut_strength,
                split_x: color.split_x,
            }),
            LodLevel::Full => out.push(ItemDrawRequest {
                position: item.position,
                rotation: item.rotation,
                scale: item.scale,
                crop_uv: item.crop_uv,
                opacity: item.opacity,
                natural_size: item.natural_size,
                texture: TextureKey::Full { asset: item.asset },
                lut_strength,
                split_x: color.split_x,
            }),
            LodLevel::Tiled => {
                for tile in visible_tiles(item, view, color) {
                    out.push(tile.draw);
                }
            }
        }
    }
    out
}

/// 需要向后台请求的纹理键（仅视口内，去重，最多 `max_keys` 个）。
pub fn build_desired_textures(
    items: &[SceneItem],
    camera: &CameraTransform,
    max_keys: usize,
) -> Vec<TextureKey> {
    let view = visible_world_rect(camera);
    let mut keys: Vec<TextureKey> = Vec::new();
    for item in items {
        if item.natural_size[0] == 0 || item.natural_size[1] == 0 {
            continue;
        }
        let (imin, imax) = item_world_aabb(item);
        if !aabb_intersects(imin, imax, view.0, view.1) {
            continue;
        }
        match choose_lod(item.natural_size, item.scale, camera.zoom) {
            LodLevel::Thumbnail(edge) => push_unique(
                &mut keys,
                TextureKey::Thumbnail {
                    asset: item.asset,
                    edge,
                },
                max_keys,
            ),
            LodLevel::Full => {
                push_unique(&mut keys, TextureKey::Full { asset: item.asset }, max_keys)
            }
            LodLevel::Tiled => {
                for tile in visible_tiles(item, view, &ColorRenderSettings::default()) {
                    push_unique(&mut keys, tile.key, max_keys);
                }
            }
        }
        if keys.len() >= max_keys {
            break;
        }
    }
    keys
}

fn push_unique(keys: &mut Vec<TextureKey>, key: TextureKey, max_keys: usize) {
    if keys.len() < max_keys && !keys.contains(&key) {
        keys.push(key);
    }
}

struct VisibleTile {
    key: TextureKey,
    draw: ItemDrawRequest,
}

/// 计算与视口相交、且落在条目裁切范围内的分块。
fn visible_tiles(
    item: &SceneItem,
    view: ([f32; 2], [f32; 2]),
    color: &ColorRenderSettings,
) -> Vec<VisibleTile> {
    let natural = item.natural_size;
    let [cols, rows] = tile_grid(natural);
    let crop_px = [
        item.crop_uv[0] * natural[0] as f32,
        item.crop_uv[1] * natural[1] as f32,
        item.crop_uv[2] * natural[0] as f32,
        item.crop_uv[3] * natural[1] as f32,
    ];
    let (sin, cos) = item.rotation.sin_cos();
    let mut tiles = Vec::new();
    for ty in 0..rows {
        for tx in 0..cols {
            let rect = tile_source_rect(natural, tx, ty);
            let (tw, th) = (rect[2], rect[3]);
            if tw == 0 || th == 0 {
                continue;
            }
            // 分块与条目裁切范围的交集（源图像素坐标）。
            let ix0 = (rect[0] as f32).max(crop_px[0]);
            let iy0 = (rect[1] as f32).max(crop_px[1]);
            let ix1 = ((rect[0] + tw) as f32).min(crop_px[2]);
            let iy1 = ((rect[1] + th) as f32).min(crop_px[3]);
            if ix1 <= ix0 || iy1 <= iy0 {
                continue;
            }
            // 可见区域中心相对条目中心的本地偏移（世界单位）。
            let local = [
                ((ix0 + ix1) * 0.5 - natural[0] as f32 * 0.5) * item.scale[0],
                ((iy0 + iy1) * 0.5 - natural[1] as f32 * 0.5) * item.scale[1],
            ];
            let center = [
                item.position[0] + local[0] * cos - local[1] * sin,
                item.position[1] + local[0] * sin + local[1] * cos,
            ];
            let world_w = (ix1 - ix0) * item.scale[0].abs();
            let world_h = (iy1 - iy0) * item.scale[1].abs();
            // 可见区域的世界 AABB（含旋转）与视口相交测试。
            let hw = (world_w * 0.5 * cos).abs() + (world_h * 0.5 * sin).abs();
            let hh = (world_w * 0.5 * sin).abs() + (world_h * 0.5 * cos).abs();
            if !aabb_intersects(
                [center[0] - hw, center[1] - hh],
                [center[0] + hw, center[1] + hh],
                view.0,
                view.1,
            ) {
                continue;
            }
            // 分块纹理内的归一化 UV。
            let uv = [
                (ix0 - rect[0] as f32) / tw as f32,
                (iy0 - rect[1] as f32) / th as f32,
                (ix1 - rect[0] as f32) / tw as f32,
                (iy1 - rect[1] as f32) / th as f32,
            ];
            tiles.push(VisibleTile {
                key: TextureKey::Tile {
                    asset: item.asset,
                    tile_x: tx,
                    tile_y: ty,
                },
                draw: ItemDrawRequest {
                    position: center,
                    rotation: item.rotation,
                    scale: item.scale,
                    crop_uv: uv,
                    opacity: item.opacity,
                    natural_size: [tw, th],
                    texture: TextureKey::Tile {
                        asset: item.asset,
                        tile_x: tx,
                        tile_y: ty,
                    },
                    lut_strength: if color.lut_enabled {
                        color.lut_strength.clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    split_x: color.split_x,
                },
            });
        }
    }
    tiles
}

/// 分块边长（供外部换算像素矩形）。
pub const fn tile_pixel_size() -> u32 {
    TILE_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;
    use refcanvas_core::CameraDampingMode;

    fn camera(pan: [f32; 2], zoom: f32, viewport: [f32; 2]) -> CameraTransform {
        CameraTransform {
            pan,
            zoom,
            viewport,
        }
    }

    fn item(natural: [u32; 2], position: [f32; 2]) -> SceneItem {
        SceneItem {
            item_id: BoardItemId(1),
            asset: AssetId(1),
            position,
            rotation: 0.0,
            scale: [1.0, 1.0],
            crop_uv: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
            natural_size: natural,
        }
    }

    #[test]
    fn visible_world_rect_matches_camera() {
        let cam = camera([100.0, 50.0], 2.0, [800.0, 600.0]);
        let (min, max) = visible_world_rect(&cam);
        assert_eq!(min, [-100.0, -100.0]);
        assert_eq!(max, [300.0, 200.0]);
    }

    #[test]
    fn item_aabb_accounts_for_rotation() {
        let mut it = item([100, 100], [0.0, 0.0]);
        it.rotation = std::f32::consts::FRAC_PI_4;
        let (min, max) = item_world_aabb(&it);
        let expected = 100.0 * 0.5 * std::f32::consts::SQRT_2;
        assert!((max[0] - expected).abs() < 1.0e-3);
        assert!((min[1] + expected).abs() < 1.0e-3);
    }

    #[test]
    fn small_item_below_thumbnail_threshold_uses_thumbnail() {
        let cam = camera([0.0, 0.0], 0.1, [1280.0, 720.0]);
        let it = item([1000, 1000], [0.0, 0.0]);
        let draws = build_draw_requests(&[it], &cam);
        assert_eq!(draws.len(), 1);
        assert_eq!(
            draws[0].texture,
            TextureKey::Thumbnail {
                asset: AssetId(1),
                edge: 256
            }
        );
    }

    #[test]
    fn zoomed_in_item_requests_full_texture() {
        let cam = camera([0.0, 0.0], 2.0, [1280.0, 720.0]);
        let it = item([1000, 1000], [0.0, 0.0]);
        let draws = build_draw_requests(&[it], &cam);
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0].texture, TextureKey::Full { asset: AssetId(1) });
        let keys = build_desired_textures(&[it], &cam, 16);
        assert_eq!(keys, vec![TextureKey::Full { asset: AssetId(1) }]);
    }

    #[test]
    fn offscreen_items_are_culled() {
        let cam = camera([0.0, 0.0], 1.0, [1000.0, 1000.0]);
        let it = item([100, 100], [5000.0, 5000.0]);
        assert!(build_draw_requests(&[it], &cam).is_empty());
        assert!(build_desired_textures(&[it], &cam, 16).is_empty());
    }

    #[test]
    fn camera_damping_mode_is_unrelated_to_scene_expansion() {
        // 确保 `CameraDampingMode` 不被误用为 LOD 输入。
        let _ = CameraDampingMode::SpringSmooth;
    }

    #[test]
    fn large_image_expands_visible_tiles_only() {
        // 5000x1000 超大图，原点 (0,0)：中心 (2500,500)；放大到 1.0 后只显示左侧一列分块。
        let cam = camera([256.0, 500.0], 1.0, [512.0, 1000.0]);
        let it = item([5000, 1000], [2500.0, 500.0]);
        let draws = build_draw_requests(&[it], &cam);
        assert_eq!(
            draws.len(),
            2,
            "expected 2 visible tiles, got {}",
            draws.len()
        );
        assert!(
            draws
                .iter()
                .all(|d| matches!(d.texture, TextureKey::Tile { tile_x: 0, .. }))
        );
        let keys = build_desired_textures(&[it], &cam, 16);
        assert_eq!(keys.len(), 2);
        assert_eq!(draws[0].crop_uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn crop_uv_limits_tiles_and_draw_uv() {
        let cam = camera([256.0, 500.0], 1.0, [512.0, 1000.0]);
        let mut it = item([5000, 1000], [2500.0, 500.0]);
        it.crop_uv = [0.0, 0.0, 0.05, 1.0]; // 只保留前 250 像素宽
        let draws = build_draw_requests(&[it], &cam);
        assert_eq!(draws.len(), 2);
        assert!((draws[0].crop_uv[2] - 250.0 / 512.0).abs() < 1.0e-4);
    }

    #[test]
    fn desired_textures_are_deduplicated_and_capped() {
        let cam = camera([0.0, 0.0], 1.0, [1280.0, 720.0]);
        let items: Vec<SceneItem> = (0..4)
            .map(|i| {
                let mut it = item([200, 200], [i as f32 * 200.0, 0.0]);
                it.asset = AssetId(i + 1);
                it
            })
            .collect();
        let keys = build_desired_textures(&items, &cam, 16);
        assert_eq!(keys.len(), 4);
        let capped = build_desired_textures(&items, &cam, 2);
        assert_eq!(capped.len(), 2);
    }
    #[test]
    fn default_draw_requests_disable_lut_and_split() {
        let cam = camera([0.0, 0.0], 2.0, [1280.0, 720.0]);
        let it = item([1000, 1000], [0.0, 0.0]);
        let draws = build_draw_requests(&[it], &cam);
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0].lut_strength, 0.0, "默认不启用仿色");
        assert!(draws[0].split_x.is_none());
    }

    #[test]
    fn color_settings_propagate_lut_strength_and_split_line() {
        let cam = camera([0.0, 0.0], 2.0, [1280.0, 720.0]);
        let it = item([1000, 1000], [0.0, 0.0]);
        let settings = ColorRenderSettings::enabled(0.75, Some(640.0));
        let draws = build_draw_requests_with_color(&[it], &cam, &settings);
        assert_eq!(draws.len(), 1);
        assert!((draws[0].lut_strength - 0.75).abs() < f32::EPSILON);
        assert_eq!(draws[0].split_x, Some(640.0));

        // 强度越界被夹紧，关闭时归零。
        let clamped = ColorRenderSettings::enabled(5.0, None);
        assert_eq!(clamped.lut_strength, 1.0);
        let off = ColorRenderSettings {
            lut_enabled: false,
            lut_strength: 0.9,
            split_x: Some(100.0),
        };
        let draws = build_draw_requests_with_color(&[it], &cam, &off);
        assert_eq!(draws[0].lut_strength, 0.0);
        assert_eq!(draws[0].split_x, Some(100.0));
    }
}
