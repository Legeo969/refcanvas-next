//! 资产库桥接层：SQLite 索引 + 磁盘缩略图缓存 + 抽屉卡片快照。
//!
//! 渲染线程只读本结构（不使用全局 `Arc<Mutex<AppState>>`）：
//! 目录扫描在独立后台线程用**独立连接**写入同一个 SQLite 文件（WAL），
//! 完成后通过 `BackendEvent::DirectoryUpdated` 通知主线程 [`Library::reload`]。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use refcanvas_core::db::{Database, DbError, NewAsset};
use refcanvas_core::scanner::{self, CancelToken, IndexOptions, ScanError, ScanSummary};
use refcanvas_core::{AssetId, AssetKind, ColorSpaceTag};
use refcanvas_media::{ThumbCache, ThumbCacheKey};

/// 应用数据目录（`%LOCALAPPDATA%/RefCanvasNext`）。
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
        .join("RefCanvasNext")
}

/// 默认索引数据库路径。
pub fn default_db_path() -> PathBuf {
    data_dir().join("library.sqlite")
}

/// 默认缩略图磁盘缓存目录（应用数据目录，不污染用户素材目录）。
pub fn default_cache_dir() -> PathBuf {
    data_dir().join("thumbs")
}

/// 资产库中的一条资产（索引库快照）。
#[derive(Debug, Clone)]
pub struct LibraryAsset {
    /// 资产标识（SQLite 主键）。
    pub id: AssetId,
    /// 磁盘路径（序列为 `shot_####.exr` 通配模式）。
    pub path: PathBuf,
    /// 展示名称。
    pub name: String,
    /// 资产大类。
    pub kind: AssetKind,
    /// 标签。
    pub tags: Vec<String>,
    /// 原始像素尺寸。
    pub size: [u32; 2],
    /// 文件字节数。
    pub byte_size: u64,
    /// 修改时间（Unix 毫秒）。
    pub modified_ms: u64,
    /// Blake3 指纹。
    pub fingerprint: Option<String>,
    /// 序列帧数（非序列为 1）。
    pub frame_count: u32,
    /// 序列首帧编号（非序列为 0）。
    pub frame_start: u32,
    /// 序列帧清单 `(帧号, 路径)`。
    pub frames: Vec<(u32, PathBuf)>,
}

impl LibraryAsset {
    /// 用于缩略图预览的磁盘路径：序列取首帧，其余取自身。
    pub fn preview_path(&self) -> &Path {
        self.frames
            .first()
            .map(|(_, path)| path.as_path())
            .unwrap_or(self.path.as_path())
    }

    /// 是否为可搓帧的序列资产。
    pub fn is_sequence(&self) -> bool {
        self.kind == AssetKind::Sequence && !self.frames.is_empty()
    }
}

/// 资产库（渲染线程独占句柄）。
pub struct Library {
    db: Database,
    cache: ThumbCache,
    assets: Vec<LibraryAsset>,
    by_id: HashMap<AssetId, usize>,
}

impl Library {
    /// 打开（或创建）索引库与缩略图缓存，并载入上次的索引快照。
    pub fn open(db_path: &Path, cache_dir: &Path) -> Result<Self, DbError> {
        let db = Database::open(db_path)?;
        let cache = ThumbCache::new(cache_dir);
        let mut library = Self {
            db,
            cache,
            assets: Vec::new(),
            by_id: HashMap::new(),
        };
        library.reload()?;
        Ok(library)
    }

    /// 从索引库重建内存快照。
    pub fn reload(&mut self) -> Result<(), DbError> {
        let records = self.db.all_assets()?;
        let mut assets = Vec::with_capacity(records.len());
        for record in records {
            // 序列资产的 `path` 是通配模式而非真实文件，不能按存在性过滤。
            if record.kind != AssetKind::Sequence
                && (!record.path.exists() || is_system_or_recycle_path(&record.path))
            {
                continue;
            }
            let frames = if record.kind == AssetKind::Sequence {
                self.db.sequence_frames(record.id)?
            } else {
                Vec::new()
            };
            let name = record
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| record.file_name());
            assets.push(LibraryAsset {
                id: record.id,
                path: record.path,
                name,
                kind: record.kind,
                tags: record.tags,
                size: [record.width, record.height],
                byte_size: record.byte_size,
                modified_ms: record.modified_ms,
                fingerprint: record.fingerprint,
                frame_count: record.frame_count.max(1),
                frame_start: record.frame_start.unwrap_or(0),
                frames,
            });
        }
        self.by_id = assets
            .iter()
            .enumerate()
            .map(|(index, asset)| (asset.id, index))
            .collect();
        self.assets = assets;
        Ok(())
    }

    /// 扫描目录并入库（同步版本；应用运行时走后台线程，测试用此入口验证整条链路）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn scan(
        &mut self,
        root: &Path,
        options: &IndexOptions,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<ScanSummary, ScanError> {
        let summary = scanner::scan_and_index(&self.db, root, options, cancel, progress)?;
        self.reload()?;
        Ok(summary)
    }

    /// 把一张本地文件（拖入窗口的图片）登记进索引库并返回资产标识。
    pub fn index_file(&mut self, path: &Path, size: [u32; 2]) -> Result<AssetId, DbError> {
        let kind = scanner::asset_kind_for_path(path).unwrap_or(AssetKind::Image);
        let mut asset = NewAsset::from_path(path, kind);
        asset.width = size[0];
        asset.height = size[1];
        asset.color_space = if kind == AssetKind::ExrHdr {
            ColorSpaceTag::LinearScRgb
        } else {
            ColorSpaceTag::Srgb
        };
        if let Ok(meta) = std::fs::metadata(path) {
            asset.byte_size = meta.len();
            asset.modified_ms = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|dur| dur.as_millis() as u64)
                .unwrap_or(0);
        }
        asset.fingerprint = scanner::fingerprint_file(path).ok();
        let record = self.db.upsert_asset(&asset)?;
        self.reload()?;
        Ok(record.id)
    }

    /// 全部资产（按路径排序）。
    pub fn assets(&self) -> &[LibraryAsset] {
        &self.assets
    }

    /// 按标识查询资产。
    pub fn asset(&self, id: AssetId) -> Option<&LibraryAsset> {
        self.by_id.get(&id).map(|index| &self.assets[*index])
    }

    /// 查询某序列指定帧的磁盘路径。
    pub fn frame_path(&self, id: AssetId, frame: u32) -> Option<&Path> {
        self.asset(id)?
            .frames
            .iter()
            .find(|(number, _)| *number == frame)
            .map(|(_, path)| path.as_path())
    }

    /// 缩略图磁盘缓存句柄。
    pub fn cache(&self) -> &ThumbCache {
        &self.cache
    }

    /// 计算某资产的缩略图缓存键（优先用库里的指纹与 mtime，避免重复读盘）。
    pub fn cache_key(&self, asset: &LibraryAsset, edge: u32) -> Option<ThumbCacheKey> {
        match &asset.fingerprint {
            Some(fingerprint) => Some(ThumbCacheKey::from_parts(
                fingerprint.clone(),
                asset.modified_ms,
                edge,
            )),
            None => ThumbCacheKey::for_path(asset.preview_path(), edge).ok(),
        }
    }
}

fn is_system_or_recycle_path(path: &Path) -> bool {
    for comp in path.components() {
        let name = comp.as_os_str().to_string_lossy();
        if refcanvas_core::scanner::should_skip_name(&name) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use refcanvas_core::scanner::CancelToken;
    use refcanvas_media::{decode_thumbnail, encode_png, gradient_rgb};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-app-library-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(
            &path,
            encode_png(&gradient_rgb(width, height)).expect("encode png"),
        )
        .expect("write png");
        path
    }

    #[test]
    fn library_scans_indexes_and_reuses_thumbnail_cache() {
        let dir = temp_dir("scan-and-cache");
        let assets_dir = dir.join("assets");
        std::fs::create_dir_all(&assets_dir).expect("create assets dir");
        write_png(&assets_dir, "hero.png", 96, 64);
        write_png(&assets_dir, "side.png", 48, 48);
        for frame in 1..=3u32 {
            write_png(&assets_dir, &format!("shot_{frame:04}.png"), 32, 32);
        }

        let db_path = dir.join("library.sqlite");
        let cache_dir = dir.join("thumbs");
        let mut library = Library::open(&db_path, &cache_dir).expect("open library");
        let summary = library
            .scan(
                &assets_dir,
                &IndexOptions::default(),
                &CancelToken::new(),
                &mut |_, _| {},
            )
            .expect("scan");
        assert_eq!(summary.indexed, 3, "2 张单图 + 1 条序列");
        assert_eq!(library.assets().len(), 3);

        let sequence = library
            .assets()
            .iter()
            .find(|asset| asset.is_sequence())
            .expect("sequence asset");
        assert_eq!(sequence.frame_count, 3);
        assert!(sequence.preview_path().ends_with("shot_0001.png"));
        assert!(library.frame_path(sequence.id, 3).is_some());

        // 缩略图写入磁盘缓存后，重新打开同一目录应直接命中，不再解码原图。
        let image = library
            .assets()
            .iter()
            .find(|asset| !asset.is_sequence())
            .expect("image asset");
        let key = library
            .cache_key(image, 128)
            .expect("cache key from fingerprint");
        let thumb = decode_thumbnail(image.preview_path(), 128).expect("decode thumb");
        library.cache().put(&key, &thumb).expect("write cache");

        drop(library);
        let library = Library::open(&db_path, &cache_dir).expect("reopen library");
        assert_eq!(library.assets().len(), 3, "索引快照应持久化");
        let hit = library
            .cache()
            .get(&key)
            .expect("read cache")
            .expect("cache hit");
        assert_eq!((hit.width, hit.height), (thumb.width, thumb.height));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_index_file_registers_dropped_image() {
        let dir = temp_dir("index-file");
        let path = write_png(&dir, "dropped.png", 40, 30);
        let mut library =
            Library::open(&dir.join("library.sqlite"), &dir.join("thumbs")).expect("open library");
        assert!(library.assets().is_empty());

        let id = library.index_file(&path, [40, 30]).expect("index file");
        assert_eq!(library.assets().len(), 1);
        let asset = library.asset(id).expect("asset");
        assert_eq!(asset.size, [40, 30]);
        assert!(asset.fingerprint.is_some());
        assert!(asset.byte_size > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
