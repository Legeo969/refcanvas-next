//! LOD + LRU 显存纹理池：以字节预算为准淘汰最久未用纹理，并精确回收显存计数。

use lru::LruCache;
use refcanvas_core::AssetId;
use thiserror::Error;

use crate::lod::TextureKey;

/// 默认显存预算：1024 MB。
pub const DEFAULT_VRAM_BUDGET_BYTES: usize = 1024 * 1024 * 1024;

/// 纹理尺寸描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDesc {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// 每像素字节数（RGBA8 = 4，RGBA16F = 8）。
    pub bytes_per_pixel: u32,
}

impl TextureDesc {
    /// RGBA8（SDR）纹理描述。
    pub fn rgba8(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            bytes_per_pixel: 4,
        }
    }

    /// RGBA16F（HDR 线性）纹理描述。
    pub fn rgba16f(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            bytes_per_pixel: 8,
        }
    }

    /// 该纹理占用的显存字节数。
    pub fn byte_size(&self) -> usize {
        self.width as usize * self.height as usize * self.bytes_per_pixel as usize
    }
}

/// 纹理池错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PoolError {
    /// 单张纹理所需字节数超过整个预算。
    #[error("texture {0:?} needs {1} bytes, exceeding the VRAM budget of {2} bytes")]
    ExceedsBudget(TextureKey, usize, usize),
    /// 底层后端分配失败。
    #[error("texture backend failed to allocate {0:?}")]
    AllocationFailed(TextureKey),
}

/// GPU 纹理后端抽象：使 [`TexturePool`] 的 LRU/预算逻辑可脱离 GPU 做单元测试。
pub trait TextureBackend {
    /// 后端持有的纹理句柄。
    type Texture;

    /// 按描述创建纹理。
    fn create(&mut self, key: TextureKey, desc: TextureDesc) -> Result<Self::Texture, PoolError>;

    /// 销毁纹理并释放显存。
    fn destroy(&mut self, key: TextureKey, texture: Self::Texture);
}

struct PoolEntry<T> {
    texture: T,
    bytes: usize,
}

/// LOD + LRU 显存纹理池。
pub struct TexturePool<B: TextureBackend> {
    backend: B,
    entries: LruCache<TextureKey, PoolEntry<B::Texture>>,
    budget_bytes: usize,
    used_bytes: usize,
    peak_bytes: usize,
    evictions: u64,
}

impl<B: TextureBackend> TexturePool<B> {
    /// 创建纹理池。
    pub fn new(backend: B, budget_bytes: usize) -> Self {
        Self {
            backend,
            entries: LruCache::unbounded(),
            budget_bytes,
            used_bytes: 0,
            peak_bytes: 0,
            evictions: 0,
        }
    }

    /// 显存预算（字节）。
    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// 动态调整显存预算（字节）；若调低后超出新预算，立即按 LRU 淘汰最久未用纹理。
    pub fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict_to_fit(0);
    }

    /// 当前已占用显存（字节）。
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// 历史峰值占用（字节）。
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    /// 累计淘汰次数。
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// 只读访问后端。
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// 可变访问后端（用于登记纹理键归属等元数据）。
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// 当前驻留纹理数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空池。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 纹理是否驻留。
    pub fn contains(&self, key: &TextureKey) -> bool {
        self.entries.contains(key)
    }

    /// 访问纹理并刷新 LRU 热度。
    pub fn get(&mut self, key: &TextureKey) -> Option<&B::Texture> {
        self.entries.get(key).map(|entry| &entry.texture)
    }

    /// 仅查看纹理但不刷新 LRU 热度。
    pub fn peek(&self, key: &TextureKey) -> Option<&B::Texture> {
        self.entries.peek(key).map(|entry| &entry.texture)
    }

    /// 插入纹理：超出预算时按 LRU 顺序淘汰离屏纹理并释放其显存。
    pub fn insert(&mut self, key: TextureKey, desc: TextureDesc) -> Result<(), PoolError> {
        let bytes = desc.byte_size();
        if bytes > self.budget_bytes {
            return Err(PoolError::ExceedsBudget(key, bytes, self.budget_bytes));
        }
        if let Some(old) = self.entries.pop(&key) {
            self.used_bytes -= old.bytes;
            self.backend.destroy(key, old.texture);
        }
        self.evict_to_fit(bytes);
        let texture = self.backend.create(key, desc)?;
        self.entries.put(key, PoolEntry { texture, bytes });
        self.used_bytes += bytes;
        self.peak_bytes = self.peak_bytes.max(self.used_bytes);
        Ok(())
    }

    /// 移除并销毁指定纹理。
    pub fn remove(&mut self, key: &TextureKey) -> bool {
        if let Some(old) = self.entries.pop(key) {
            self.used_bytes -= old.bytes;
            self.backend.destroy(*key, old.texture);
            true
        } else {
            false
        }
    }

    /// 清空全部纹理。
    pub fn clear(&mut self) {
        while let Some((key, entry)) = self.entries.pop_lru() {
            self.used_bytes -= entry.bytes;
            self.backend.destroy(key, entry.texture);
        }
    }

    /// 淘汰最久未用的纹理直到能容纳 `required_bytes`。
    fn evict_to_fit(&mut self, required_bytes: usize) {
        while self.used_bytes + required_bytes > self.budget_bytes {
            let Some((key, entry)) = self.entries.pop_lru() else {
                break;
            };
            self.used_bytes -= entry.bytes;
            self.backend.destroy(key, entry.texture);
            self.evictions += 1;
        }
    }
}

/// 便捷构造：资产缩略图键。
pub fn thumbnail_key(asset: AssetId, edge: u32) -> TextureKey {
    TextureKey::Thumbnail { asset, edge }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct FakeBackend {
        next_id: u64,
        live: HashMap<u64, usize>,
        created: usize,
        destroyed: usize,
    }

    struct FakeTexture {
        id: u64,
    }

    impl TextureBackend for FakeBackend {
        type Texture = FakeTexture;

        fn create(
            &mut self,
            _key: TextureKey,
            desc: TextureDesc,
        ) -> Result<Self::Texture, PoolError> {
            self.next_id += 1;
            self.live.insert(self.next_id, desc.byte_size());
            self.created += 1;
            Ok(FakeTexture { id: self.next_id })
        }

        fn destroy(&mut self, _key: TextureKey, texture: Self::Texture) {
            self.live.remove(&texture.id);
            self.destroyed += 1;
        }
    }

    fn key(n: u64) -> TextureKey {
        TextureKey::Full { asset: AssetId(n) }
    }

    /// 5x5 RGBA8 = 100 字节。
    fn desc_100() -> TextureDesc {
        TextureDesc::rgba8(5, 5)
    }

    #[test]
    fn texture_desc_byte_size_matches_format() {
        assert_eq!(TextureDesc::rgba8(3840, 2160).byte_size(), 3840 * 2160 * 4);
        assert_eq!(
            TextureDesc::rgba16f(1920, 1080).byte_size(),
            1920 * 1080 * 8
        );
    }

    #[test]
    fn evicts_least_recently_used_texture_and_reclaims_bytes_exactly() {
        let mut pool = TexturePool::new(FakeBackend::default(), 1000);
        for n in 0..6 {
            pool.insert(key(n), desc_100())
                .expect("insert within budget");
        }
        assert_eq!(pool.used_bytes(), 600);
        assert_eq!(pool.peak_bytes(), 600);
        assert_eq!(pool.evictions(), 0);

        // 访问 0 号纹理，使其成为最近使用。
        assert!(pool.get(&key(0)).is_some());

        // 再插入 4 张，总需求 1000 字节，正好等于预算。
        for n in 6..10 {
            pool.insert(key(n), desc_100())
                .expect("insert up to budget");
        }
        assert_eq!(pool.used_bytes(), 1000);
        assert_eq!(pool.evictions(), 0);

        // 再插入一张：必须淘汰最久未用的 1 号纹理。
        pool.insert(key(10), desc_100())
            .expect("insert with eviction");
        assert_eq!(pool.evictions(), 1);
        assert_eq!(pool.used_bytes(), 1000);
        assert_eq!(pool.len(), 10);
        assert!(
            !pool.contains(&key(1)),
            "least recently used texture should be evicted"
        );
        assert!(
            pool.contains(&key(0)),
            "recently used texture should stay resident"
        );
        assert!(pool.contains(&key(10)));

        // 后端真实存活纹理数量与计数一致。
        let backend = pool_backend(&pool);
        assert_eq!(backend.live.len(), 10);
        assert_eq!(backend.created, 11);
        assert_eq!(backend.destroyed, 1);
        assert_eq!(backend.live.values().sum::<usize>(), 1000);
        assert_eq!(pool.peak_bytes(), 1000);
    }

    #[test]
    fn oversized_texture_is_rejected_without_evicting_existing_entries() {
        let mut pool = TexturePool::new(FakeBackend::default(), 1000);
        pool.insert(key(1), desc_100()).expect("insert");
        let huge = TextureDesc::rgba8(100, 100); // 40000 字节
        let err = pool
            .insert(key(2), huge)
            .expect_err("must reject oversized texture");
        assert_eq!(err, PoolError::ExceedsBudget(key(2), 40000, 1000));
        assert_eq!(pool.used_bytes(), 100);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.evictions(), 0);
    }

    #[test]
    fn reinserting_same_key_replaces_texture_and_updates_accounting() {
        let mut pool = TexturePool::new(FakeBackend::default(), 1000);
        pool.insert(key(1), desc_100()).expect("insert 100 bytes");
        pool.insert(key(2), desc_100()).expect("insert 100 bytes");
        assert_eq!(pool.used_bytes(), 200);

        // 同键替换为 300 字节的纹理。
        pool.insert(key(1), TextureDesc::rgba8(5, 15))
            .expect("replace");
        assert_eq!(pool.used_bytes(), 400);
        assert_eq!(pool.len(), 2);
        let backend = pool_backend(&pool);
        assert_eq!(backend.destroyed, 1);
        assert_eq!(backend.live.len(), 2);
        assert_eq!(backend.live.values().sum::<usize>(), 400);
    }

    #[test]
    fn remove_and_clear_free_all_bytes() {
        let mut pool = TexturePool::new(FakeBackend::default(), 1000);
        for n in 0..4 {
            pool.insert(key(n), desc_100()).expect("insert");
        }
        assert!(pool.remove(&key(2)));
        assert!(!pool.remove(&key(2)));
        assert_eq!(pool.used_bytes(), 300);
        pool.clear();
        assert_eq!(pool.used_bytes(), 0);
        assert!(pool.is_empty());
        assert!(pool_backend(&pool).live.is_empty());
    }

    #[test]
    fn insert_within_freed_space_does_not_evict() {
        let mut pool = TexturePool::new(FakeBackend::default(), 300);
        pool.insert(key(1), desc_100()).expect("insert");
        pool.insert(key(2), desc_100()).expect("insert");
        pool.insert(key(3), desc_100()).expect("insert");
        assert_eq!(pool.used_bytes(), 300);
        assert!(pool.remove(&key(2)));
        pool.insert(key(4), desc_100()).expect("insert after free");
        assert_eq!(pool.evictions(), 0);
        assert_eq!(pool.used_bytes(), 300);
        assert!(pool.contains(&key(1)) && pool.contains(&key(3)) && pool.contains(&key(4)));
    }

    #[test]
    fn set_budget_bytes_evicts_lru_immediately_when_shrunk() {
        let mut pool = TexturePool::new(FakeBackend::default(), 1000);
        for n in 0..5 {
            pool.insert(key(n), desc_100()).expect("insert");
        }
        assert_eq!(pool.used_bytes(), 500);
        assert_eq!(pool.evictions(), 0);

        // 刷新 0 号纹理热度，使其在缩减预算时得以保留。
        assert!(pool.get(&key(0)).is_some());

        // 缩小至 300 字节：应立即淘汰最久未用的 1 号与 2 号纹理。
        pool.set_budget_bytes(300);
        assert_eq!(pool.budget_bytes(), 300);
        assert!(pool.used_bytes() <= 300);
        assert_eq!(pool.used_bytes(), 300);
        assert_eq!(pool.len(), 3);
        assert_eq!(pool.evictions(), 2);
        assert!(pool.contains(&key(0)));
        assert!(!pool.contains(&key(1)));
        assert!(!pool.contains(&key(2)));
        assert!(pool.contains(&key(3)));
        assert!(pool.contains(&key(4)));
        let backend = pool_backend(&pool);
        assert_eq!(backend.live.len(), 3);
        assert_eq!(backend.destroyed, 2);
        assert_eq!(backend.live.values().sum::<usize>(), 300);

        // 调高预算不应淘汰或触发错误。
        pool.set_budget_bytes(800);
        assert_eq!(pool.budget_bytes(), 800);
        assert_eq!(pool.used_bytes(), 300);
        assert_eq!(pool.evictions(), 2);

        // 缩至 0 应清空所有驻留纹理。
        pool.set_budget_bytes(0);
        assert_eq!(pool.used_bytes(), 0);
        assert!(pool.is_empty());
        assert_eq!(pool.evictions(), 5);
        assert!(pool_backend(&pool).live.is_empty());
    }

    /// 取出池内后端（仅测试使用）。
    fn pool_backend(pool: &TexturePool<FakeBackend>) -> &FakeBackend {
        &pool.backend
    }
}
