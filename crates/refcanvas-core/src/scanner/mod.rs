//! 目录扫描子系统：`jwalk` 并行扫描、图片序列折叠、Blake3 指纹重连与 `notify` 增量监听。
//!
//! 本模块只处理磁盘元数据与逻辑分组，不读取像素、不复制用户源文件；
//! 入库统一走 [`crate::db::Database`]（只存路径与元数据）。

pub mod fingerprint;
pub mod sequence;
pub mod walk;
pub mod watch;

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::db::{Database, DbError, NewAsset};
use crate::domain::{AssetKind, ColorSpaceTag};

pub use fingerprint::{
    FINGERPRINT_EDGE_BYTES, FingerprintedFile, Reconnect, fingerprint_file, fingerprint_parts,
    plan_reconnect,
};
pub use sequence::{
    FoldedFiles, FrameName, SequenceFrame, SequenceGroup, fold_sequences, parse_frame_name,
};
pub use walk::{
    CancelToken, NAS_SCAN_THREADS, ScanConfig, ScanOutcome, ScannedFile, asset_kind_for_extension,
    asset_kind_for_path, scan_directory, should_skip_name,
};
pub use watch::{ChangeKind, DEBOUNCE_WINDOW, Debouncer, DirectoryChange, DirectoryWatcher};

/// 扫描子系统错误。
#[derive(Debug, Error)]
pub enum ScanError {
    /// 文件读取错误。
    #[error("读取文件失败 {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// 目录监听错误。
    #[error("监听目录失败 {path}: {source}")]
    Watch {
        /// 监听路径。
        path: String,
        /// 底层 notify 错误。
        #[source]
        source: notify::Error,
    },
    /// 索引库错误。
    #[error("数据库错误: {0}")]
    Db(#[from] DbError),
}

/// 扫描入库选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexOptions {
    /// 目录遍历配置（并发上限 / 是否递归）。
    pub config: ScanConfig,
    /// 是否把连续编号帧折叠为 `Sequence` 资产。
    pub fold_sequences: bool,
    /// 是否计算 Blake3 快速指纹（超大目录可关掉换取速度）。
    pub compute_fingerprints: bool,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            config: ScanConfig::default(),
            fold_sequences: true,
            compute_fingerprints: true,
        }
    }
}

/// 一次「扫描 + 入库」的统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanSummary {
    /// 扫描根目录。
    pub root: PathBuf,
    /// 遍历到的磁盘条目数。
    pub scanned_entries: usize,
    /// 单张资产数量。
    pub singles: usize,
    /// 折叠出的序列数量。
    pub sequences: usize,
    /// 实际写入索引库的资产数量。
    pub indexed: usize,
    /// 是否被取消令牌提前中断。
    pub cancelled: bool,
    /// 遍历错误。
    pub errors: Vec<String>,
}

/// 扫描目录并把结果写入索引库。
///
/// `progress(scanned, indexed)` 会在遍历过程中与入库完成后被回调。
pub fn scan_and_index(
    db: &Database,
    root: &Path,
    options: &IndexOptions,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<ScanSummary, ScanError> {
    let outcome = scan_directory(root, &options.config, cancel, &mut |scanned| {
        progress(scanned, 0);
    });
    let mut summary = ScanSummary {
        root: outcome.root.clone(),
        scanned_entries: outcome.scanned_entries,
        cancelled: outcome.cancelled,
        errors: outcome.errors.clone(),
        ..ScanSummary::default()
    };

    let paths: Vec<PathBuf> = outcome.files.iter().map(|file| file.path.clone()).collect();
    let folded = if options.fold_sequences {
        fold_sequences(&paths)
    } else {
        FoldedFiles {
            singles: paths.clone(),
            sequences: Vec::new(),
        }
    };
    summary.singles = folded.singles.len();
    summary.sequences = folded.sequences.len();

    // 单张文件：按路径索引回扫描元数据。
    let by_path: std::collections::HashMap<&Path, &ScannedFile> = outcome
        .files
        .iter()
        .map(|file| (file.path.as_path(), file))
        .collect();
    let mut batch: Vec<NewAsset> = Vec::with_capacity(outcome.files.len());
    for path in &folded.singles {
        if let Some(file) = by_path.get(path.as_path()) {
            batch.push(new_asset_for_file(file, options.compute_fingerprints));
        }
    }
    // 序列：路径使用通配模式，帧范围与补零位数写入元数据。
    let sequence_count = folded.sequences.len();
    for group in &folded.sequences {
        let first = group.frames.first().map(|frame| frame.path.as_path());
        let byte_size = first
            .and_then(|path| by_path.get(path))
            .map(|file| file.byte_size)
            .unwrap_or(0);
        let modified_ms = first
            .and_then(|path| by_path.get(path))
            .map(|file| file.modified_ms)
            .unwrap_or(0);
        batch.push(NewAsset {
            path: group.pattern_path(),
            kind: AssetKind::Sequence,
            color_space: color_space_for_kind(sequence_frame_kind(group)),
            byte_size,
            modified_ms,
            width: 0,
            height: 0,
            fingerprint: None,
            frame_count: group.frame_count() as u32,
            frame_start: group.first_number(),
            frame_end: group.last_number(),
            padding: Some(group.padding),
        });
    }

    let ids = db.upsert_assets(&batch)?;
    summary.indexed = ids.len();

    // 序列帧表：供抽屉搓帧与预览直接取路径。
    let offset = batch.len() - sequence_count;
    for (index, group) in folded.sequences.iter().enumerate() {
        let asset_id = ids[offset + index];
        let frames: Vec<(u32, PathBuf)> = group
            .frames
            .iter()
            .map(|frame| (frame.number, frame.path.clone()))
            .collect();
        db.set_sequence_frames(asset_id, &frames)?;
    }

    progress(summary.scanned_entries, summary.indexed);
    Ok(summary)
}

fn new_asset_for_file(file: &ScannedFile, with_fingerprint: bool) -> NewAsset {
    let fingerprint = if with_fingerprint {
        fingerprint_file(&file.path).ok()
    } else {
        None
    };
    NewAsset {
        path: file.path.clone(),
        kind: file.kind,
        color_space: color_space_for_kind(file.kind),
        byte_size: file.byte_size,
        modified_ms: file.modified_ms,
        width: 0,
        height: 0,
        fingerprint,
        frame_count: 1,
        frame_start: None,
        frame_end: None,
        padding: None,
    }
}

fn color_space_for_kind(kind: AssetKind) -> ColorSpaceTag {
    match kind {
        AssetKind::ExrHdr => ColorSpaceTag::LinearScRgb,
        _ => ColorSpaceTag::Srgb,
    }
}

fn sequence_frame_kind(group: &SequenceGroup) -> AssetKind {
    asset_kind_for_extension(&group.extension).unwrap_or(AssetKind::Image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::AssetId;

    fn temp_tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-core-scanner-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create tree");
        dir
    }

    fn touch(dir: &Path, rel: &str, bytes: usize) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&path, vec![3u8; bytes]).expect("write file");
    }

    #[test]
    fn scanner_scan_and_index_folds_sequences_and_stores_frames() {
        let dir = temp_tree("index-sequence");
        for frame in 1..=4u32 {
            touch(&dir, &format!("shot_{frame:04}.exr"), 64 + frame as usize);
        }
        touch(&dir, "cover.png", 32);

        let db = Database::open_in_memory().expect("open db");
        let mut ticks = Vec::new();
        let summary = scan_and_index(
            &db,
            &dir,
            &IndexOptions::default(),
            &CancelToken::new(),
            &mut |scanned, indexed| ticks.push((scanned, indexed)),
        )
        .expect("scan and index");

        assert!(!summary.cancelled);
        assert!(summary.errors.is_empty(), "errors: {:?}", summary.errors);
        assert_eq!(summary.singles, 1);
        assert_eq!(summary.sequences, 1);
        assert_eq!(summary.indexed, 2, "4 帧折叠为 1 条序列 + 1 张单图");
        assert!(ticks.len() >= 2, "扫描过程与入库完成都应回调进度");
        assert_eq!(ticks.last().copied(), Some((summary.scanned_entries, 2)));

        let assets = db.assets_under(&dir).expect("assets");
        assert_eq!(assets.len(), 2);

        let sequence = assets
            .iter()
            .find(|asset| asset.kind == AssetKind::Sequence)
            .expect("sequence asset");
        assert_eq!(sequence.frame_count, 4);
        assert_eq!(sequence.frame_start, Some(1));
        assert_eq!(sequence.frame_end, Some(4));
        assert_eq!(sequence.padding, Some(4));
        assert_eq!(sequence.color_space, ColorSpaceTag::LinearScRgb);
        assert!(
            sequence.path.to_string_lossy().contains("shot_####.exr"),
            "序列逻辑路径应为通配模式: {}",
            sequence.path.display()
        );

        let frames = db.sequence_frames(sequence.id).expect("frames");
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].0, 1);
        assert!(frames[3].1.ends_with("shot_0004.exr"));

        let cover = assets
            .iter()
            .find(|asset| asset.kind == AssetKind::Image)
            .expect("image asset");
        assert_eq!(cover.byte_size, 32);
        assert!(cover.fingerprint.is_some(), "单张应写入 Blake3 指纹");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_scan_and_index_without_folding_keeps_every_frame() {
        let dir = temp_tree("index-no-fold");
        for frame in 1..=3u32 {
            touch(&dir, &format!("shot_{frame:04}.png"), 16);
        }
        let db = Database::open_in_memory().expect("open db");
        let options = IndexOptions {
            fold_sequences: false,
            compute_fingerprints: false,
            ..IndexOptions::default()
        };
        let summary = scan_and_index(&db, &dir, &options, &CancelToken::new(), &mut |_, _| {})
            .expect("scan and index");
        assert_eq!(summary.sequences, 0);
        assert_eq!(summary.singles, 3);
        assert_eq!(db.count_assets().expect("count"), 3);
        let assets = db.all_assets().expect("assets");
        assert!(assets.iter().all(|asset| asset.fingerprint.is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_scan_and_index_reconnects_renamed_file_by_fingerprint() {
        let dir = temp_tree("index-reconnect");
        touch(&dir, "hero.png", 4096);
        touch(&dir, "other.png", 2048);

        let db = Database::open_in_memory().expect("open db");
        let first = scan_and_index(
            &db,
            &dir,
            &IndexOptions::default(),
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("first scan");
        assert_eq!(first.indexed, 2);
        let before = db.all_assets().expect("assets");
        let hero = before
            .iter()
            .find(|asset| asset.file_name() == "hero.png")
            .expect("hero asset");
        let old_path = hero.path.clone();
        let old_fingerprint = hero.fingerprint.clone().expect("fingerprint");
        let old_id = hero.id;

        // 改名（模拟用户在资源管理器里重命名素材）。
        std::fs::rename(dir.join("hero.png"), dir.join("hero_renamed.png")).expect("rename");

        // 第二次扫描：新路径入库，旧记录断链。
        let second = scan_and_index(
            &db,
            &dir,
            &IndexOptions::default(),
            &CancelToken::new(),
            &mut |_, _| {},
        )
        .expect("second scan");
        assert_eq!(second.indexed, 2);
        let after = db.all_assets().expect("assets");
        assert!(
            after
                .iter()
                .any(|asset| asset.path.ends_with("hero_renamed.png")),
            "新路径应已入库"
        );

        let missing = vec![FingerprintedFile {
            path: old_path.clone(),
            fingerprint: old_fingerprint.clone(),
            byte_size: hero.byte_size,
        }];
        let scanned: Vec<FingerprintedFile> = after
            .iter()
            .filter_map(|asset| {
                asset
                    .fingerprint
                    .as_ref()
                    .map(|fingerprint| FingerprintedFile {
                        path: asset.path.clone(),
                        fingerprint: fingerprint.clone(),
                        byte_size: asset.byte_size,
                    })
            })
            .collect();
        let plan = plan_reconnect(&missing, &scanned);
        assert_eq!(plan.len(), 1, "应按指纹把断链资产重连到新路径");
        assert_eq!(plan[0].old_path, old_path);
        assert_eq!(plan[0].new_path, dir.join("hero_renamed.png"));
        assert_eq!(plan[0].fingerprint, old_fingerprint);

        // 重连后旧记录可以被安全清理，元数据（白板引用）迁移到新 id。
        let new_id: AssetId = after
            .iter()
            .find(|asset| asset.path == dir.join("hero_renamed.png"))
            .map(|asset| asset.id)
            .expect("new asset id");
        assert_ne!(new_id, old_id);
        assert!(db.delete_asset(old_id).expect("delete stale asset"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
