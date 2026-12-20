//! LOD 选择与大图分块策略。
//!
//! 策略（见执行计划书 M1-T3 / M1-T4）：
//! - 屏幕投影长边 `<= 128px` 绑定 256px 缩略图；
//! - `<= 384px` 绑定 512px 缩略图；
//! - 再大则请求高清原图；宽或高超过 4096px 的超大图改为按 512x512 Tile 流式加载。

use refcanvas_core::AssetId;

/// 超大图分块边长（源图像素）。
pub const TILE_SIZE: u32 = 512;
/// 触发分块解码的尺寸阈值（任一维度超过即分块）。
pub const LARGE_IMAGE_EDGE: u32 = 4096;
/// 小缩略图长边。
pub const THUMBNAIL_EDGE_SMALL: u32 = 256;
/// 大缩略图长边。
pub const THUMBNAIL_EDGE_LARGE: u32 = 512;
/// 缩略图 LOD 的屏幕投影长边阈值。
pub const LOD_THUMBNAIL_SCREEN_EDGE: f32 = 384.0;
/// 小缩略图 LOD 的屏幕投影长边阈值。
pub const LOD_SMALL_THUMBNAIL_SCREEN_EDGE: f32 = 128.0;
/// 进入分块档位要求单个分块在屏幕上的投影边长不小于该值，
/// 否则在缩小视图时一次性可见分块过多（会退回 512 缩略图）。
pub const LOD_TILE_MIN_SCREEN_EDGE: f32 = 128.0;

/// 纹理缓存键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureKey {
    /// 缩略图（`edge` 为请求的目标长边）。
    Thumbnail { asset: AssetId, edge: u32 },
    /// 原图整图。
    Full { asset: AssetId },
    /// 超大图分块（`tile_x` / `tile_y` 为分块列/行索引）。
    Tile {
        asset: AssetId,
        tile_x: u32,
        tile_y: u32,
    },
}

/// LOD 档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LodLevel {
    /// 使用指定长边的缩略图。
    Thumbnail(u32),
    /// 使用原图。
    Full,
    /// 使用 512x512 分块。
    Tiled,
}

/// 该原始尺寸是否必须走分块解码。
pub fn needs_tiling(natural: [u32; 2]) -> bool {
    natural[0] > LARGE_IMAGE_EDGE || natural[1] > LARGE_IMAGE_EDGE
}

/// 条目在屏幕上的投影长边（像素）。
pub fn projected_screen_long_edge(natural: [u32; 2], scale: [f32; 2], zoom: f32) -> f32 {
    let w = natural[0] as f32 * scale[0].abs();
    let h = natural[1] as f32 * scale[1].abs();
    w.max(h) * zoom
}

/// 根据原始尺寸、世界缩放与当前相机缩放选择 LOD 档位。
pub fn choose_lod(natural: [u32; 2], scale: [f32; 2], zoom: f32) -> LodLevel {
    let screen_edge = projected_screen_long_edge(natural, scale, zoom);
    if needs_tiling(natural) {
        let tile_edge = TILE_SIZE as f32 * scale[0].abs().max(scale[1].abs()) * zoom;
        if screen_edge <= LOD_THUMBNAIL_SCREEN_EDGE || tile_edge < LOD_TILE_MIN_SCREEN_EDGE {
            LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
        } else {
            LodLevel::Tiled
        }
    } else if screen_edge <= LOD_SMALL_THUMBNAIL_SCREEN_EDGE {
        LodLevel::Thumbnail(THUMBNAIL_EDGE_SMALL)
    } else if screen_edge <= LOD_THUMBNAIL_SCREEN_EDGE {
        LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
    } else {
        LodLevel::Full
    }
}

/// 分块网格的列数与行数。
pub fn tile_grid(natural: [u32; 2]) -> [u32; 2] {
    [
        natural[0].div_ceil(TILE_SIZE).max(1),
        natural[1].div_ceil(TILE_SIZE).max(1),
    ]
}

/// 指定分块在源图中的像素矩形 `[x, y, width, height]`。
pub fn tile_source_rect(natural: [u32; 2], tile_x: u32, tile_y: u32) -> [u32; 4] {
    let x = tile_x.saturating_mul(TILE_SIZE);
    let y = tile_y.saturating_mul(TILE_SIZE);
    let w = natural[0].saturating_sub(x).min(TILE_SIZE);
    let h = natural[1].saturating_sub(y).min(TILE_SIZE);
    [x, y, w, h]
}

/// 从源图矩形反推分块索引（用于把解码结果映射回 [`TextureKey`]）。
pub fn tile_index_from_rect(rect: [u32; 4]) -> [u32; 2] {
    [rect[0] / TILE_SIZE, rect[1] / TILE_SIZE]
}

/// 由 LOD 档位得到单纹理键（分块档位返回 `None`）。
pub fn single_texture_key(asset: AssetId, lod: LodLevel) -> Option<TextureKey> {
    match lod {
        LodLevel::Thumbnail(edge) => Some(TextureKey::Thumbnail { asset, edge }),
        LodLevel::Full => Some(TextureKey::Full { asset }),
        LodLevel::Tiled => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lod_thresholds_match_policy() {
        let natural = [1000, 1000];
        let scale = [1.0, 1.0];
        // 投影长边 100 -> 256 缩略图
        assert_eq!(
            choose_lod(natural, scale, 0.1),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_SMALL)
        );
        // 投影长边 128 边界 -> 256 缩略图
        assert_eq!(
            choose_lod(natural, scale, 0.128),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_SMALL)
        );
        // 投影长边 300 -> 512 缩略图
        assert_eq!(
            choose_lod(natural, scale, 0.3),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
        );
        // 投影长边 384 边界 -> 512 缩略图
        assert_eq!(
            choose_lod(natural, scale, 0.384),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
        );
        // 投影长边 385 -> 原图
        assert_eq!(choose_lod(natural, scale, 0.385), LodLevel::Full);
        assert_eq!(choose_lod(natural, scale, 4.0), LodLevel::Full);
    }

    #[test]
    fn large_images_switch_to_tiles_when_zoomed_in() {
        let natural = [5000, 1000];
        let scale = [1.0, 1.0];
        assert!(needs_tiling(natural));
        // 投影长边 250 -> 仍用 512 缩略图
        assert_eq!(
            choose_lod(natural, scale, 0.05),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
        );
        // 投影长边 1000 但单块投影仅 102.4px（< 128px）-> 仍用 512 缩略图，避免一次可见过多分块
        assert_eq!(
            choose_lod(natural, scale, 0.2),
            LodLevel::Thumbnail(THUMBNAIL_EDGE_LARGE)
        );
        // 单块投影 153.6px（>= 128px）-> 进入分块档位
        assert_eq!(choose_lod(natural, scale, 0.3), LodLevel::Tiled);
    }

    #[test]
    fn tiling_threshold_is_strictly_above_4096() {
        assert!(!needs_tiling([4096, 4096]));
        assert!(needs_tiling([4097, 4096]));
        assert!(needs_tiling([4096, 4097]));
        assert!(!needs_tiling([3840, 2160]));
    }

    #[test]
    fn tile_grid_and_rects_cover_image_exactly() {
        let natural = [5000, 1300];
        assert_eq!(tile_grid(natural), [10, 3]);
        assert_eq!(tile_source_rect(natural, 0, 0), [0, 0, 512, 512]);
        assert_eq!(tile_source_rect(natural, 9, 0), [4608, 0, 392, 512]);
        assert_eq!(tile_source_rect(natural, 9, 2), [4608, 1024, 392, 276]);
        assert_eq!(tile_index_from_rect([4608, 1024, 392, 276]), [9, 2]);
    }

    #[test]
    fn single_texture_key_maps_lod_levels() {
        let asset = AssetId(7);
        assert_eq!(
            single_texture_key(asset, LodLevel::Thumbnail(256)),
            Some(TextureKey::Thumbnail { asset, edge: 256 })
        );
        assert_eq!(
            single_texture_key(asset, LodLevel::Full),
            Some(TextureKey::Full { asset })
        );
        assert_eq!(single_texture_key(asset, LodLevel::Tiled), None);
    }
}
