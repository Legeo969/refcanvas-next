//! 本地磁盘缩略图缓存（应用数据目录，绝不污染用户素材目录）。
//!
//! 键 = `blake3 指纹（头部+尾部+文件大小） + mtime + 目标长边`，
//! 因此源文件被修改或替换后缓存自动失效；二次打开同一目录直接命中磁盘缓存，不再重复解码原图。

pub mod scheduler;

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use thiserror::Error;

use refcanvas_core::scanner::{ScanError, fingerprint_file};

use crate::decode::DecodedImage;

pub use scheduler::{
    CancelReason, CancelRecord, RequestKind, ScheduleStats, ScheduledRequest, ViewportScheduler,
};

/// 缓存文件魔数（8 字节）。
pub const CACHE_MAGIC: [u8; 8] = *b"RCTHUMB1";
/// 缓存文件扩展名。
pub const CACHE_FILE_EXTENSION: &str = "rthumb";
/// 缓存格式版本。
pub const CACHE_FORMAT_VERSION: u32 = 1;

/// 缩略图缓存键。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbCacheKey {
    /// 源文件的 Blake3 快速指纹（十六进制）。
    pub fingerprint: String,
    /// 源文件修改时间（Unix 毫秒）。
    pub modified_ms: u64,
    /// 缩略图目标长边像素数。
    pub target_edge: u32,
}

impl ThumbCacheKey {
    /// 由磁盘路径计算缓存键（读取元数据 + 头尾 64 KiB 指纹）。
    pub fn for_path(path: &Path, target_edge: u32) -> Result<Self, CacheError> {
        let metadata = std::fs::metadata(path).map_err(|source| CacheError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let modified_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|dur| dur.as_millis() as u64)
            .unwrap_or(0);
        let fingerprint = fingerprint_file(path)?;
        Ok(Self {
            fingerprint,
            modified_ms,
            target_edge,
        })
    }

    /// 由已知指纹与 mtime 直接构造键（避免重复读盘）。
    pub fn from_parts(fingerprint: impl Into<String>, modified_ms: u64, target_edge: u32) -> Self {
        Self {
            fingerprint: fingerprint.into(),
            modified_ms,
            target_edge,
        }
    }

    /// 分片子目录名（取指纹前 2 位，避免单目录塞入上万文件）。
    pub fn shard(&self) -> String {
        self.fingerprint.chars().take(2).collect()
    }

    /// 缓存文件名。
    pub fn file_name(&self) -> String {
        format!(
            "{}_{}_{}.{}",
            self.fingerprint, self.modified_ms, self.target_edge, CACHE_FILE_EXTENSION
        )
    }
}

/// 缓存错误。
#[derive(Debug, Error)]
pub enum CacheError {
    /// 磁盘读写失败。
    #[error("缓存 IO 失败 {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// 指纹计算失败。
    #[error("计算缓存键失败: {0}")]
    Scan(#[from] ScanError),
    /// 缓存文件损坏或版本不兼容。
    #[error("缓存文件格式无效: {0}")]
    InvalidFormat(String),
}

/// 缓存统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// 缓存文件数。
    pub files: usize,
    /// 缓存占用字节数。
    pub bytes: u64,
}

/// 分级缩略图磁盘缓存。
#[derive(Debug, Clone)]
pub struct ThumbCache {
    root: PathBuf,
}

impl ThumbCache {
    /// 在应用数据目录下创建缓存（`root` 建议为 `%LOCALAPPDATA%/RefCanvasNext/thumbs`）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 缓存根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 某个键对应的缓存文件路径。
    pub fn entry_path(&self, key: &ThumbCacheKey) -> PathBuf {
        self.root.join(key.shard()).join(key.file_name())
    }

    /// 是否已命中磁盘缓存。
    pub fn contains(&self, key: &ThumbCacheKey) -> bool {
        self.entry_path(key).is_file()
    }

    /// 读取缓存；未命中返回 `Ok(None)`，文件损坏返回错误（调用方可忽略后重新解码）。
    pub fn get(&self, key: &ThumbCacheKey) -> Result<Option<DecodedImage>, CacheError> {
        let path = self.entry_path(key);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(|source| CacheError::Io {
            path: path.display().to_string(),
            source,
        })?;
        decode_thumb(&bytes).map(Some)
    }

    /// 写入缓存（先写临时文件再原子改名，避免半截文件被读到）。
    pub fn put(&self, key: &ThumbCacheKey, image: &DecodedImage) -> Result<PathBuf, CacheError> {
        let path = self.entry_path(key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| CacheError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let bytes = encode_thumb(image, key.target_edge);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &bytes).map_err(|source| CacheError::Io {
            path: tmp.display().to_string(),
            source,
        })?;
        std::fs::rename(&tmp, &path).map_err(|source| CacheError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(path)
    }

    /// 删除某条缓存。
    pub fn remove(&self, key: &ThumbCacheKey) -> bool {
        std::fs::remove_file(self.entry_path(key)).is_ok()
    }

    /// 清空全部缓存，返回删除的文件数。
    pub fn clear(&self) -> Result<usize, CacheError> {
        let mut removed = 0;
        for entry in self.entries()? {
            if std::fs::remove_file(&entry.path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// 缓存统计（文件数与占用字节数）。
    pub fn stats(&self) -> Result<CacheStats, CacheError> {
        let mut stats = CacheStats::default();
        for entry in self.entries()? {
            stats.files += 1;
            stats.bytes += entry.bytes;
        }
        Ok(stats)
    }

    fn entries(&self) -> Result<Vec<CacheEntry>, CacheError> {
        let mut out = Vec::new();
        let shards = match std::fs::read_dir(&self.root) {
            Ok(reader) => reader,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(source) => {
                return Err(CacheError::Io {
                    path: self.root.display().to_string(),
                    source,
                });
            }
        };
        for shard in shards {
            let shard = shard.map_err(|source| CacheError::Io {
                path: self.root.display().to_string(),
                source,
            })?;
            if !shard.path().is_dir() {
                continue;
            }
            let files = std::fs::read_dir(shard.path()).map_err(|source| CacheError::Io {
                path: shard.path().display().to_string(),
                source,
            })?;
            for file in files {
                let file = file.map_err(|source| CacheError::Io {
                    path: shard.path().display().to_string(),
                    source,
                })?;
                let path = file.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some(CACHE_FILE_EXTENSION) {
                    continue;
                }
                let bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                out.push(CacheEntry { path, bytes });
            }
        }
        Ok(out)
    }
}

struct CacheEntry {
    path: PathBuf,
    bytes: u64,
}

/// 把缩略图编码为缓存文件字节。
pub fn encode_thumb(image: &DecodedImage, target_edge: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + image.pixels.len());
    out.extend_from_slice(&CACHE_MAGIC);
    out.extend_from_slice(&CACHE_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&image.width.to_le_bytes());
    out.extend_from_slice(&image.height.to_le_bytes());
    out.extend_from_slice(&target_edge.to_le_bytes());
    out.extend_from_slice(&image.pixels);
    out
}

/// 解析缓存文件字节为图像。
pub fn decode_thumb(bytes: &[u8]) -> Result<DecodedImage, CacheError> {
    if bytes.len() < 24 {
        return Err(CacheError::InvalidFormat(format!(
            "长度不足: {} 字节",
            bytes.len()
        )));
    }
    if bytes[..8] != CACHE_MAGIC {
        return Err(CacheError::InvalidFormat("魔数不匹配".to_string()));
    }
    let read_u32 = |offset: usize| -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let version = read_u32(8);
    if version != CACHE_FORMAT_VERSION {
        return Err(CacheError::InvalidFormat(format!("不支持的版本 {version}")));
    }
    let width = read_u32(12);
    let height = read_u32(16);
    let pixels = &bytes[24..];
    let expected = width as usize * height as usize * 4;
    if pixels.len() != expected {
        return Err(CacheError::InvalidFormat(format!(
            "像素长度不符: 期望 {expected}，实际 {}",
            pixels.len()
        )));
    }
    Ok(DecodedImage {
        width,
        height,
        pixels: pixels.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{encode_png, gradient_rgb};

    fn temp_cache(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-media-cache-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp cache dir");
        dir
    }

    fn write_source(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(
            &path,
            encode_png(&gradient_rgb(width, height)).expect("encode png"),
        )
        .expect("write source");
        path
    }

    #[test]
    fn cache_roundtrip_writes_and_reads_thumbnail() {
        let dir = temp_cache("roundtrip");
        let source = write_source(&dir, "source.png", 64, 32);
        let cache = ThumbCache::new(dir.join("thumbs"));
        let key = ThumbCacheKey::for_path(&source, 32).expect("cache key");

        assert!(!cache.contains(&key), "首次访问不应命中");
        assert!(cache.get(&key).expect("get miss").is_none());

        let image = crate::decode::decode_thumbnail(&source, 32).expect("decode thumb");
        let stored = cache.put(&key, &image).expect("put");
        assert!(stored.is_file());
        assert!(cache.contains(&key));

        let hit = cache.get(&key).expect("get hit").expect("cache hit");
        assert_eq!((hit.width, hit.height), (image.width, image.height));
        assert_eq!(hit.pixels, image.pixels);

        let stats = cache.stats().expect("stats");
        assert_eq!(stats.files, 1);
        assert!(stats.bytes > 24);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_key_changes_when_source_changes() {
        let dir = temp_cache("invalidate");
        let source = write_source(&dir, "source.png", 32, 32);
        let cache = ThumbCache::new(dir.join("thumbs"));
        let first = ThumbCacheKey::for_path(&source, 64).expect("first key");
        let image = crate::decode::decode_thumbnail(&source, 64).expect("decode");
        cache.put(&first, &image).expect("put");

        // 覆盖写入不同内容 -> 指纹与 mtime 变化 -> 缓存自动失效。
        std::thread::sleep(std::time::Duration::from_millis(10));
        let other = gradient_rgb(48, 48);
        std::fs::write(&source, encode_png(&other).expect("encode")).expect("rewrite");
        let second = ThumbCacheKey::for_path(&source, 64).expect("second key");
        assert_ne!(first.fingerprint, second.fingerprint, "内容变化必须换指纹");
        assert!(!cache.contains(&second), "新键不应命中旧缓存");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_rejects_corrupt_files() {
        let dir = temp_cache("corrupt");
        let cache = ThumbCache::new(dir.join("thumbs"));
        let key = ThumbCacheKey::from_parts("abcdef0123456789", 1234, 64);
        let path = cache.entry_path(&key);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create shard");
        std::fs::write(&path, b"not-a-thumb").expect("write corrupt");
        let err = cache.get(&key).expect_err("corrupt file must error");
        assert!(matches!(err, CacheError::InvalidFormat(_)));

        assert!(decode_thumb(b"short").is_err());
        let mut wrong_magic = encode_thumb(&gradient_rgb(4, 4), 4);
        wrong_magic[0] = b'X';
        assert!(decode_thumb(&wrong_magic).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_stats_clear_and_remove() {
        let dir = temp_cache("stats");
        let cache = ThumbCache::new(dir.join("thumbs"));
        let image = gradient_rgb(16, 16);
        for index in 0..3u32 {
            let key = ThumbCacheKey::from_parts(format!("fp{index:02}"), 100 + index as u64, 64);
            cache.put(&key, &image).expect("put");
        }
        assert_eq!(cache.stats().expect("stats").files, 3);

        let key = ThumbCacheKey::from_parts("fp00", 100, 64);
        assert!(cache.remove(&key));
        assert!(!cache.remove(&key));
        assert_eq!(cache.stats().expect("stats").files, 2);

        assert_eq!(cache.clear().expect("clear"), 2);
        assert_eq!(cache.stats().expect("stats").files, 0);

        // 空目录 / 不存在的缓存根目录都返回 0 而不是报错。
        let missing = ThumbCache::new(dir.join("nope"));
        assert_eq!(missing.stats().expect("missing stats").files, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_key_shards_by_fingerprint_prefix() {
        let key = ThumbCacheKey::from_parts("a1b2c3d4", 42, 256);
        assert_eq!(key.shard(), "a1");
        assert_eq!(key.file_name(), "a1b2c3d4_42_256.rthumb");
        let cache = ThumbCache::new("C:/cache");
        assert_eq!(
            cache.entry_path(&key),
            PathBuf::from("C:/cache/a1/a1b2c3d4_42_256.rthumb")
        );
    }
}
