//! wgpu 纹理后端：把 [`TexturePool`](crate::pool::TexturePool) 接到真实的 `wgpu::Texture`。
//!
//! 池内的 `TextureKey` 是 LOD 语义键（缩略图/原图/分块），而 `DecodedImageReady` 事件只带
//! `asset_id` 与 `tile_rect`；因此本模块额外维护 `TextureKey -> AssetId` 的登记表，
//! 由应用层在收到解码事件时用 [`GpuTextureBackend::resolve_key`] 反查。

use std::collections::HashMap;

use crate::lod::{THUMBNAIL_EDGE_LARGE, THUMBNAIL_EDGE_SMALL, TextureKey, tile_index_from_rect};
use crate::pool::{PoolError, TextureBackend, TextureDesc};
use refcanvas_core::AssetId;

/// GPU 纹理后端：创建 `Rgba8UnormSrgb` 纹理并登记键与资产的对应关系。
pub struct GpuTextureBackend {
    device: wgpu::Device,
    keys: HashMap<TextureKey, AssetId>,
}

impl GpuTextureBackend {
    /// 创建后端。
    pub fn new(device: wgpu::Device) -> Self {
        Self {
            device,
            keys: HashMap::new(),
        }
    }

    /// 登记一个纹理键归属的资产。
    pub fn register(&mut self, key: TextureKey, asset: AssetId) {
        self.keys.insert(key, asset);
    }

    /// 查询纹理键归属的资产。
    pub fn asset_of(&self, key: &TextureKey) -> Option<AssetId> {
        self.keys.get(key).copied()
    }

    /// 由解码事件反查应写入的纹理键。
    ///
    /// - `tile_rect = Some(rect)`：超大图分块（`Tile`）；
    /// - `tile_rect = None` 且尺寸等于请求的缩略图长边：缩略图（`Thumbnail`）；
    /// - 其余为整图（`Full`）。
    pub fn resolve_key(
        asset: AssetId,
        width: u32,
        height: u32,
        tile_rect: Option<[u32; 4]>,
        requested_edge: Option<u32>,
    ) -> TextureKey {
        if let Some(rect) = tile_rect {
            let [tile_x, tile_y] = tile_index_from_rect(rect);
            return TextureKey::Tile {
                asset,
                tile_x,
                tile_y,
            };
        }
        let long_edge = width.max(height);
        match requested_edge {
            Some(edge) if long_edge <= edge => TextureKey::Thumbnail { asset, edge },
            _ => TextureKey::Full { asset },
        }
    }

    /// 后端持有的设备引用。
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }
}

impl TextureBackend for GpuTextureBackend {
    type Texture = wgpu::Texture;

    fn create(&mut self, _key: TextureKey, desc: TextureDesc) -> Result<Self::Texture, PoolError> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("refcanvas-quad-texture"),
            size: wgpu::Extent3d {
                width: desc.width.max(1),
                height: desc.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Ok(texture)
    }

    fn destroy(&mut self, _key: TextureKey, _texture: Self::Texture) {}
}

/// 给定缩略图目标长边，返回对应 LOD 的纹理键（用于请求去重）。
pub fn thumbnail_key_for(asset: AssetId, target_edge: u32) -> TextureKey {
    let edge = if target_edge <= THUMBNAIL_EDGE_SMALL {
        THUMBNAIL_EDGE_SMALL
    } else {
        THUMBNAIL_EDGE_LARGE
    };
    TextureKey::Thumbnail { asset, edge }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_key_maps_tile_rect_to_tile_index() {
        let key = GpuTextureBackend::resolve_key(
            AssetId(5),
            512,
            512,
            Some([4608, 1024, 512, 512]),
            None,
        );
        assert_eq!(
            key,
            TextureKey::Tile {
                asset: AssetId(5),
                tile_x: 9,
                tile_y: 2
            }
        );
    }

    #[test]
    fn resolve_key_maps_thumbnail_by_long_edge() {
        let key = GpuTextureBackend::resolve_key(AssetId(5), 512, 256, None, Some(512));
        assert_eq!(
            key,
            TextureKey::Thumbnail {
                asset: AssetId(5),
                edge: 512
            }
        );
        let key = GpuTextureBackend::resolve_key(AssetId(5), 100, 50, None, Some(256));
        assert_eq!(
            key,
            TextureKey::Thumbnail {
                asset: AssetId(5),
                edge: 256
            }
        );
    }

    #[test]
    fn resolve_key_defaults_to_full_image() {
        let key = GpuTextureBackend::resolve_key(AssetId(5), 3840, 2160, None, None);
        assert_eq!(key, TextureKey::Full { asset: AssetId(5) });
        // 尺寸超过请求的缩略图长边（说明是整图）时也归为 Full。
        let key = GpuTextureBackend::resolve_key(AssetId(5), 3840, 2160, None, Some(512));
        assert_eq!(key, TextureKey::Full { asset: AssetId(5) });
    }

    #[test]
    fn thumbnail_key_for_snaps_to_supported_edges() {
        assert_eq!(
            thumbnail_key_for(AssetId(1), 64),
            TextureKey::Thumbnail {
                asset: AssetId(1),
                edge: THUMBNAIL_EDGE_SMALL
            }
        );
        assert_eq!(
            thumbnail_key_for(AssetId(1), 384),
            TextureKey::Thumbnail {
                asset: AssetId(1),
                edge: THUMBNAIL_EDGE_LARGE
            }
        );
    }
}
