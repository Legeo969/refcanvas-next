//! 大目录 / NAS 多线程扫描（`jwalk`）+ 可取消令牌。
//!
//! 只产出文件元数据（路径、大类、大小、修改时间），不读取像素、不复制文件。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::domain::AssetKind;

/// 默认扫描并发上限。
pub const DEFAULT_SCAN_THREADS: usize = 4;
/// NAS / 网络路径的温和并发上限。
pub const NAS_SCAN_THREADS: usize = 2;

/// 扫描配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    /// 是否递归子目录。
    pub recursive: bool,
    /// 并行遍历线程上限（NAS 建议 1–2）。
    pub max_threads: usize,
    /// 是否跟随符号链接（默认关闭，避免环）。
    pub follow_links: bool,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            recursive: true,
            max_threads: DEFAULT_SCAN_THREADS,
            follow_links: false,
        }
    }
}

impl ScanConfig {
    /// NAS / 网络路径的温和并发配置。
    pub fn gentle() -> Self {
        Self {
            max_threads: NAS_SCAN_THREADS,
            ..Self::default()
        }
    }

    /// 只扫描根目录本层。
    pub fn non_recursive() -> Self {
        Self {
            recursive: false,
            ..Self::default()
        }
    }
}

/// 可取消令牌（`AtomicBool`），供主线程随时中断扫描。
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    /// 新建未取消的令牌。
    pub fn new() -> Self {
        Self::default()
    }

    /// 请求取消。
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// 是否已请求取消。
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// 扫描到的单个素材文件（仅元数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    /// 磁盘路径。
    pub path: PathBuf,
    /// 资产大类。
    pub kind: AssetKind,
    /// 文件字节数。
    pub byte_size: u64,
    /// 修改时间（Unix 毫秒）。
    pub modified_ms: u64,
}

/// 一次目录扫描的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    /// 扫描根目录。
    pub root: PathBuf,
    /// 识别出的素材文件（按路径排序）。
    pub files: Vec<ScannedFile>,
    /// 实际遍历到的磁盘条目数（含目录与未知类型）。
    pub scanned_entries: usize,
    /// 是否因取消令牌提前结束。
    pub cancelled: bool,
    /// 遍历错误（最多保留 32 条）。
    pub errors: Vec<String>,
}

/// 过滤 Windows 回收站（`$RECYCLE.BIN` / `$I*`）、系统卷与开发构建目录，防止垃圾文件污染资产库。
pub fn should_skip_name(name: &str) -> bool {
    name.starts_with('$')
        || name.starts_with('.')
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("Windows")
        || name.eq_ignore_ascii_case("ProgramData")
        || name.eq_ignore_ascii_case("Recovery")
        || name.eq_ignore_ascii_case("MSOCache")
        || name.eq_ignore_ascii_case("Config.Msi")
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
}

/// 按扩展名推断资产大类；未知类型返回 `None`（不入库）。
pub fn asset_kind_for_extension(ext: &str) -> Option<AssetKind> {
    let lower = ext.trim_start_matches('.').to_ascii_lowercase();
    match lower.as_str() {
        "png" | "jpg" | "jpeg" | "jpe" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "ico"
        | "qoi" | "avif" | "psd" => Some(AssetKind::Image),
        "exr" | "hdr" | "hdri" => Some(AssetKind::ExrHdr),
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "mxf" | "wmv" => Some(AssetKind::Video),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" => Some(AssetKind::Audio),
        "gltf" | "glb" | "obj" | "fbx" | "stl" | "ply" | "usd" | "usdz" => Some(AssetKind::Model3D),
        "pdf" => Some(AssetKind::Pdf),
        _ => None,
    }
}

/// 按路径推断资产大类。
pub fn asset_kind_for_path(path: &Path) -> Option<AssetKind> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .and_then(asset_kind_for_extension)
}

/// 多线程扫描目录；`progress` 在遍历过程中被周期性回调（参数为已遍历条目数）。
pub fn scan_directory(
    root: &Path,
    config: &ScanConfig,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(usize),
) -> ScanOutcome {
    let mut outcome = ScanOutcome {
        root: root.to_path_buf(),
        ..ScanOutcome::default()
    };
    if !root.is_dir() {
        outcome
            .errors
            .push(format!("{} 不是可扫描的目录", root.display()));
        return outcome;
    }
    let threads = config.max_threads.max(1);
    let depth = if config.recursive { usize::MAX } else { 1 };
    let walker = jwalk::WalkDir::new(root)
        .parallelism(jwalk::Parallelism::RayonNewPool(threads))
        .max_depth(depth)
        .follow_links(config.follow_links)
        .skip_hidden(true)
        .process_read_dir(|_depth, _path, _state, children| {
            children.retain(|entry| match entry {
                Ok(dir_entry) => !should_skip_name(&dir_entry.file_name().to_string_lossy()),
                Err(_) => false,
            });
        });

    for entry in walker {
        if cancel.is_cancelled() {
            outcome.cancelled = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                if outcome.errors.len() < 32 {
                    outcome.errors.push(err.to_string());
                }
                continue;
            }
        };
        outcome.scanned_entries += 1;
        if outcome.scanned_entries % 128 == 0 {
            progress(outcome.scanned_entries);
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(kind) = asset_kind_for_path(&path) else {
            continue;
        };
        let (byte_size, modified_ms) = match entry.metadata() {
            Ok(meta) => {
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|dur| dur.as_millis() as u64)
                    .unwrap_or(0);
                (meta.len(), modified_ms)
            }
            Err(err) => {
                if outcome.errors.len() < 32 {
                    outcome.errors.push(format!("{}: {err}", path.display()));
                }
                continue;
            }
        };
        outcome.files.push(ScannedFile {
            path,
            kind,
            byte_size,
            modified_ms,
        });
    }
    progress(outcome.scanned_entries);
    outcome.files.sort_by(|a, b| a.path.cmp(&b.path));
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("refcanvas-core-scanner-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).expect("create tree");
        dir
    }

    fn touch(dir: &Path, rel: &str, bytes: usize) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&path, vec![7u8; bytes]).expect("write file");
    }

    #[test]
    fn scanner_walk_finds_supported_kinds_and_skips_unknown() {
        let dir = temp_tree("walk-kinds");
        touch(&dir, "a.png", 10);
        touch(&dir, "b.exr", 20);
        touch(&dir, "sub/c.mp4", 30);
        touch(&dir, "sub/d.obj", 40);
        touch(&dir, "sub/e.pdf", 50);
        touch(&dir, "notes.txt", 60);

        let mut ticks = 0usize;
        let outcome = scan_directory(
            &dir,
            &ScanConfig::default(),
            &CancelToken::new(),
            &mut |_| ticks += 1,
        );
        assert!(!outcome.cancelled);
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert_eq!(outcome.files.len(), 5, "未知类型不应入库");
        assert!(ticks >= 1, "扫描进度至少回调一次");

        let kinds: Vec<AssetKind> = outcome.files.iter().map(|file| file.kind).collect();
        assert!(kinds.contains(&AssetKind::Image));
        assert!(kinds.contains(&AssetKind::ExrHdr));
        assert!(kinds.contains(&AssetKind::Video));
        assert!(kinds.contains(&AssetKind::Model3D));
        assert!(kinds.contains(&AssetKind::Pdf));
        let png = outcome
            .files
            .iter()
            .find(|file| file.path.ends_with("a.png"))
            .expect("png entry");
        assert_eq!(png.byte_size, 10);
        assert!(png.modified_ms > 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_walk_non_recursive_stays_in_root() {
        let dir = temp_tree("walk-flat");
        touch(&dir, "top.png", 4);
        touch(&dir, "sub/deep.png", 4);

        let outcome = scan_directory(
            &dir,
            &ScanConfig::non_recursive(),
            &CancelToken::new(),
            &mut |_| {},
        );
        assert_eq!(outcome.files.len(), 1);
        assert!(outcome.files[0].path.ends_with("top.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_walk_cancel_token_stops_early() {
        let dir = temp_tree("walk-cancel");
        for idx in 0..20 {
            touch(&dir, &format!("sub/frame_{idx:04}.png"), 4);
        }
        let cancel = CancelToken::new();
        cancel.cancel();
        let outcome = scan_directory(&dir, &ScanConfig::default(), &cancel, &mut |_| {});
        assert!(outcome.cancelled, "取消后应立即结束");
        assert!(outcome.files.is_empty());

        let fresh = CancelToken::new();
        assert!(!fresh.is_cancelled());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scanner_walk_reports_missing_root() {
        let outcome = scan_directory(
            Path::new("D:/definitely-missing-refcanvas-dir"),
            &ScanConfig::default(),
            &CancelToken::new(),
            &mut |_| {},
        );
        assert!(outcome.files.is_empty());
        assert_eq!(outcome.errors.len(), 1);
    }

    #[test]
    fn scanner_walk_kind_table_is_stable() {
        assert_eq!(asset_kind_for_extension("PNG"), Some(AssetKind::Image));
        assert_eq!(asset_kind_for_extension(".exr"), Some(AssetKind::ExrHdr));
        assert_eq!(asset_kind_for_extension("hdr"), Some(AssetKind::ExrHdr));
        assert_eq!(asset_kind_for_extension("mov"), Some(AssetKind::Video));
        assert_eq!(asset_kind_for_extension("glb"), Some(AssetKind::Model3D));
        assert_eq!(asset_kind_for_extension("pdf"), Some(AssetKind::Pdf));
        assert_eq!(asset_kind_for_extension("txt"), None);
        assert_eq!(
            asset_kind_for_path(Path::new("x/y/z.webp")),
            Some(AssetKind::Image)
        );
    }
}
