//! 瞬时本地目录浏览器状态（非递归 `read_dir`，点击任意磁盘/文件夹 < 1ms 立即展示）。
//!
//! - 彻底杜绝点击 `D:` 触发 14 万文件全盘递归扫描与 `$RECYCLE.BIN` 污染
//! - 自动过滤 `$RECYCLE.BIN`、`System Volume Information`、`$*` 隐藏/系统目录与垃圾文件
//! - 将当前目录内的媒体文件分配独立临时 `AssetId`（`1 << 48` 起步）并注册到 `SharedPathMap`，
//!   直接复用现有后台 `DecodePool` 为可见卡片按需解码真实缩略图

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use refcanvas_core::scanner::{asset_kind_for_path, should_skip_name};
use refcanvas_core::{AssetId, AssetKind};
use refcanvas_media::SharedPathMap;
use refcanvas_ui::{BrowseFolder, BrowseMedia, BrowseViewData, InspectorPreview, TrashedItemView};

/// 浏览器临时资产 ID 起始偏移（避开 SQLite 自增 ID 与 `SCRUB_ASSET_ID_BASE = 1 << 50`）。
const BROWSE_ASSET_ID_BASE: u64 = 1 << 48;
/// 子目录展平（Flat View）最大遍历深度。
const FLAT_VIEW_MAX_DEPTH: usize = 8;
/// 子目录展平（Flat View）最多收集的媒体数量（防止在盘符根目录卡死）。
const FLAT_VIEW_MAX_ITEMS: usize = 5_000;

/// 回收站中暂存的被移除参考板条目。
#[derive(Debug, Clone)]
pub struct TrashedBoardItem {
    /// 文件展示名。
    pub name: String,
    /// 磁盘原路径。
    pub path: PathBuf,
    /// 来源参考板名称。
    pub from_board: String,
}

/// 单个窗口的本地目录浏览器状态。
pub struct BrowserState {
    /// 当前浏览目录。
    pub current_dir: Option<PathBuf>,
    /// 后退历史栈。
    back_stack: Vec<PathBuf>,
    /// 前进历史栈。
    forward_stack: Vec<PathBuf>,
    /// 当前目录的子文件夹列表（已排序）。
    folders: Vec<BrowseFolder>,
    /// 当前目录的媒体文件列表（已排序）。
    media: Vec<BrowseMedia>,
    /// 路径 -> 稳定 `AssetId` 映射（切换目录后再回来直接复用已解码缩略图）。
    id_by_path: HashMap<PathBuf, AssetId>,
    /// `AssetId` -> 路径反查。
    path_by_id: HashMap<AssetId, PathBuf>,
    /// 已向解码池发起过缩略图请求的 `AssetId` 集合（避免每帧重复提交）。
    requested_thumbs: HashSet<AssetId>,
    /// 下一个可用的临时 `AssetId`。
    next_id: u64,
    /// 顶部打开的多个目录标签页。
    tabs: Vec<PathBuf>,
    /// 当前激活标签下标。
    active_tab: usize,
    /// 是否展平显示子目录全部素材（Flat View）。
    pub flat_view: bool,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            current_dir: None,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            folders: Vec::new(),
            media: Vec::new(),
            id_by_path: HashMap::new(),
            path_by_id: HashMap::new(),
            requested_thumbs: HashSet::new(),
            next_id: BROWSE_ASSET_ID_BASE,
            tabs: Vec::new(),
            active_tab: 0,
            flat_view: false,
        }
    }
}

impl BrowserState {
    /// 打开指定目录（瞬时非递归读取），自动过滤 Windows 系统/回收站垃圾条目。
    pub fn open_dir(&mut self, dir: PathBuf, push_history: bool, paths: &SharedPathMap) {
        if push_history
            && let Some(prev) = self.current_dir.as_ref()
            && prev != &dir
        {
            self.back_stack.push(prev.clone());
            self.forward_stack.clear();
        }
        self.current_dir = Some(dir.clone());
        if self.tabs.is_empty() {
            self.tabs.push(dir);
            self.active_tab = 0;
        } else {
            let idx = self.active_tab.min(self.tabs.len() - 1);
            self.tabs[idx] = dir;
        }
        self.reload(paths);
    }

    /// 后退到上一个访问目录。
    pub fn go_back(&mut self, paths: &SharedPathMap) -> Option<PathBuf> {
        let prev = self.back_stack.pop()?;
        if let Some(cur) = self.current_dir.replace(prev.clone()) {
            self.forward_stack.push(cur);
        }
        self.reload(paths);
        Some(prev)
    }

    /// 前进到下一个目录。
    pub fn go_forward(&mut self, paths: &SharedPathMap) -> Option<PathBuf> {
        let next = self.forward_stack.pop()?;
        if let Some(cur) = self.current_dir.replace(next.clone()) {
            self.back_stack.push(cur);
        }
        self.reload(paths);
        Some(next)
    }

    /// 返回当前目录的父目录。
    pub fn go_up(&mut self, paths: &SharedPathMap) -> Option<PathBuf> {
        let parent = self.current_dir.as_ref()?.parent()?.to_path_buf();
        self.open_dir(parent.clone(), true, paths);
        Some(parent)
    }

    /// 切换子目录展平（Flat View）并刷新当前视图。
    pub fn set_flat_view(&mut self, flat: bool, paths: &SharedPathMap) {
        if self.flat_view == flat {
            return;
        }
        self.flat_view = flat;
        self.reload(paths);
    }

    /// 在当前目录创建子文件夹并刷新。
    pub fn create_folder(&mut self, name: &str, paths: &SharedPathMap) -> Result<PathBuf, String> {
        let dir = self
            .current_dir
            .as_ref()
            .ok_or_else(|| "当前没有打开的目录".to_string())?;
        let clean = validate_entry_name(name)?;
        let target = dir.join(&clean);
        if target.exists() {
            return Err(format!("已存在同名文件或文件夹：{clean}"));
        }
        std::fs::create_dir(&target).map_err(|e| format!("创建文件夹失败：{e}"))?;
        self.reload(paths);
        Ok(target)
    }

    /// 原地重命名文件或文件夹并刷新。
    pub fn rename_entry(
        &mut self,
        target: &Path,
        new_name: &str,
        paths: &SharedPathMap,
    ) -> Result<PathBuf, String> {
        if !target.exists() {
            return Err("原文件或文件夹不存在".to_string());
        }
        let clean = validate_entry_name(new_name)?;
        let parent = target
            .parent()
            .ok_or_else(|| "无法重命名根目录".to_string())?;
        let dest = parent.join(&clean);
        let same_path_case_only = target
            .file_name()
            .is_some_and(|old| old.to_string_lossy().eq_ignore_ascii_case(&clean));
        if dest.exists() && !same_path_case_only {
            return Err(format!("目标名称已存在：{clean}"));
        }
        std::fs::rename(target, &dest).map_err(|e| format!("重命名失败：{e}"))?;
        self.reload(paths);
        Ok(dest)
    }

    /// 刷新当前目录内容。
    pub fn reload(&mut self, paths: &SharedPathMap) {
        self.folders.clear();
        self.media.clear();
        self.requested_thumbs.clear();

        let Some(root) = self.current_dir.clone() else {
            return;
        };

        let mut folders = Vec::new();
        let mut media = Vec::new();

        if self.flat_view {
            let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
            queue.push_back((root, 0));
            while let Some((dir, depth)) = queue.pop_front() {
                if media.len() >= FLAT_VIEW_MAX_ITEMS {
                    break;
                }
                let Ok(read_dir) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in read_dir.flatten() {
                    if media.len() >= FLAT_VIEW_MAX_ITEMS {
                        break;
                    }
                    let file_name = entry.file_name().to_string_lossy().into_owned();
                    if should_skip_name(&file_name) {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(file_type) = entry.file_type() else {
                        continue;
                    };
                    if file_type.is_symlink() {
                        continue;
                    }
                    if file_type.is_dir() {
                        if depth < FLAT_VIEW_MAX_DEPTH {
                            queue.push_back((path, depth + 1));
                        }
                    } else if file_type.is_file()
                        && let Some(kind) = asset_kind_for_path(&path)
                    {
                        let meta = entry.metadata().ok();
                        let byte_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                        let modified_secs = meta
                            .as_ref()
                            .and_then(|m| m.modified().ok())
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let asset_id = self.intern_asset(&path, paths);
                        media.push(BrowseMedia {
                            asset_id,
                            name: file_name,
                            path,
                            kind,
                            byte_size,
                            modified_secs,
                            thumbnail: None,
                            thumbnail_size: None,
                        });
                    }
                }
            }
        } else {
            let Ok(read_dir) = std::fs::read_dir(&root) else {
                return;
            };
            for entry in read_dir.flatten() {
                let file_name = entry.file_name().to_string_lossy().into_owned();
                if should_skip_name(&file_name) {
                    continue;
                }
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    folders.push(BrowseFolder {
                        name: file_name,
                        path,
                    });
                } else if file_type.is_file()
                    && let Some(kind) = asset_kind_for_path(&path)
                {
                    let meta = entry.metadata().ok();
                    let byte_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified_secs = meta
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let asset_id = self.intern_asset(&path, paths);
                    media.push(BrowseMedia {
                        asset_id,
                        name: file_name,
                        path,
                        kind,
                        byte_size,
                        modified_secs,
                        thumbnail: None,
                        thumbnail_size: None,
                    });
                }
            }
        }

        folders.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        media.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });

        self.folders = folders;
        self.media = media;
    }

    /// 切换到指定目录标签页。
    pub fn select_tab(&mut self, index: usize, paths: &SharedPathMap) -> Option<PathBuf> {
        let dir = self.tabs.get(index)?.clone();
        self.active_tab = index;
        self.current_dir = Some(dir.clone());
        self.reload(paths);
        Some(dir)
    }

    /// 新建目录标签页（复制当前目录）。
    pub fn new_tab(&mut self, paths: &SharedPathMap) -> Option<PathBuf> {
        let dir = self.current_dir.clone()?;
        self.tabs.push(dir.clone());
        self.active_tab = self.tabs.len() - 1;
        self.reload(paths);
        Some(dir)
    }

    /// 关闭指定目录标签页（至少保留 1 个）。
    pub fn close_tab(&mut self, index: usize, paths: &SharedPathMap) -> Option<PathBuf> {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return None;
        }
        self.tabs.remove(index);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        let dir = self.tabs[self.active_tab].clone();
        self.current_dir = Some(dir.clone());
        self.reload(paths);
        Some(dir)
    }

    /// 导出当前打开的全部标签页路径与激活下标（用于持久化）。
    pub fn tabs_snapshot(&self) -> (Vec<PathBuf>, usize) {
        (self.tabs.clone(), self.active_tab)
    }

    /// 从持久化状态恢复多标签页。
    pub fn restore_tabs(&mut self, tabs: Vec<PathBuf>, active: usize, paths: &SharedPathMap) {
        let valid: Vec<PathBuf> = tabs.into_iter().filter(|p| p.is_dir()).collect();
        if valid.is_empty() {
            return;
        }
        self.tabs = valid;
        self.active_tab = active.min(self.tabs.len() - 1);
        self.current_dir = Some(self.tabs[self.active_tab].clone());
        self.reload(paths);
    }

    /// 按 `AssetId` 反查磁盘路径。
    pub fn path_of(&self, id: AssetId) -> Option<&Path> {
        self.path_by_id.get(&id).map(PathBuf::as_path)
    }

    /// 按 `AssetId` 查询当前目录内的媒体类型。
    pub fn kind_of(&self, id: AssetId) -> Option<AssetKind> {
        self.media
            .iter()
            .find(|item| item.asset_id == id)
            .map(|item| item.kind)
    }

    /// 扫描当前目录媒体条目中的全部 `AssetKind::Audio`，若命中 `id` 则返回 1-based 序号与总数。
    pub fn audio_track_position(&self, id: AssetId) -> Option<(usize, usize)> {
        let mut total = 0_usize;
        let mut found = None;
        for item in &self.media {
            if item.kind == AssetKind::Audio {
                total += 1;
                if item.asset_id == id {
                    found = Some(total);
                }
            }
        }
        found.map(|idx| (idx, total))
    }

    /// 在当前目录的 `AssetKind::Audio` 列表中按 `delta`（`-1` 上一曲 / `+1` 下一曲）定位目标音频。
    ///
    /// 手动切歌传 `wrap = true` 循环切换；自然播完自动连播传 `wrap = false`，到末尾后返回 `None`。
    pub fn step_audio_track(&self, current: AssetId, delta: i32, wrap: bool) -> Option<AssetId> {
        let audio_ids: Vec<AssetId> = self
            .media
            .iter()
            .filter(|item| item.kind == AssetKind::Audio)
            .map(|item| item.asset_id)
            .collect();
        if audio_ids.is_empty() {
            return None;
        }
        let cur_idx = audio_ids.iter().position(|&id| id == current)?;
        let len = audio_ids.len() as isize;
        let target = cur_idx as isize + delta as isize;
        let next_idx = if wrap {
            target.rem_euclid(len) as usize
        } else {
            if target < 0 || target >= len {
                return None;
            }
            target as usize
        };
        Some(audio_ids[next_idx])
    }

    /// 记录缩略图请求（返回 `true` 表示首次请求，应提交给解码池）。
    pub fn mark_thumb_requested(&mut self, id: AssetId) -> bool {
        self.requested_thumbs.insert(id)
    }

    /// 投影为本帧 `BrowseViewData`，回填已解码的缩略图纹理句柄。
    pub fn project(
        &self,
        thumbnails: &HashMap<AssetId, egui::TextureHandle>,
        trash: &[TrashedBoardItem],
        viewing_trash: bool,
        inspector: InspectorPreview,
    ) -> BrowseViewData {
        let media = self
            .media
            .iter()
            .map(|item| {
                let mut cloned = item.clone();
                if let Some(handle) = thumbnails.get(&item.asset_id) {
                    cloned.thumbnail = Some(handle.id());
                    let s = handle.resolution();
                    cloned.thumbnail_size = Some([s[0] as f32, s[1] as f32]);
                }
                cloned
            })
            .collect();

        let trashed = trash
            .iter()
            .enumerate()
            .map(|(index, item)| TrashedItemView {
                index,
                name: item.name.clone(),
                path: item.path.clone(),
                from_board: item.from_board.clone(),
            })
            .collect();

        BrowseViewData {
            current_dir: self.current_dir.clone(),
            can_back: !self.back_stack.is_empty(),
            can_forward: !self.forward_stack.is_empty(),
            can_up: self.current_dir.as_ref().and_then(|d| d.parent()).is_some(),
            folders: self.folders.clone(),
            media,
            trashed,
            viewing_trash,
            inspector,
            tabs: self
                .tabs
                .iter()
                .map(|p| {
                    let label = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| p.to_string_lossy().into_owned());
                    (label, p.clone())
                })
                .collect(),
            active_tab: self.active_tab,
        }
    }

    fn intern_asset(&mut self, path: &Path, paths: &SharedPathMap) -> AssetId {
        if let Some(&existing) = self.id_by_path.get(path) {
            return existing;
        }
        let id = AssetId(self.next_id);
        self.next_id += 1;
        let owned = path.to_path_buf();
        self.id_by_path.insert(owned.clone(), id);
        self.path_by_id.insert(id, owned.clone());
        paths.insert(id, owned);
        id
    }
}

/// 校验新建文件夹 / 重命名输入的合法性（禁止空名、`.`/`..` 及 Windows 非法路径字符）。
fn validate_entry_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("名称不能为空".to_string());
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err("名称不能包含 / \\ : * ? \" < > |".to_string());
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_browser() -> BrowserState {
        BrowserState {
            media: vec![
                BrowseMedia {
                    asset_id: AssetId(1),
                    name: "img.png".to_string(),
                    path: PathBuf::from("img.png"),
                    kind: AssetKind::Image,
                    byte_size: 10,
                    modified_secs: 0,
                    thumbnail: None,
                    thumbnail_size: None,
                },
                BrowseMedia {
                    asset_id: AssetId(2),
                    name: "a.mp3".to_string(),
                    path: PathBuf::from("a.mp3"),
                    kind: AssetKind::Audio,
                    byte_size: 20,
                    modified_secs: 0,
                    thumbnail: None,
                    thumbnail_size: None,
                },
                BrowseMedia {
                    asset_id: AssetId(3),
                    name: "b.wav".to_string(),
                    path: PathBuf::from("b.wav"),
                    kind: AssetKind::Audio,
                    byte_size: 30,
                    modified_secs: 0,
                    thumbnail: None,
                    thumbnail_size: None,
                },
                BrowseMedia {
                    asset_id: AssetId(4),
                    name: "c.flac".to_string(),
                    path: PathBuf::from("c.flac"),
                    kind: AssetKind::Audio,
                    byte_size: 40,
                    modified_secs: 0,
                    thumbnail: None,
                    thumbnail_size: None,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn audio_track_position_returns_one_based_index() {
        let b = sample_browser();
        assert_eq!(b.audio_track_position(AssetId(1)), None);
        assert_eq!(b.audio_track_position(AssetId(2)), Some((1, 3)));
        assert_eq!(b.audio_track_position(AssetId(3)), Some((2, 3)));
        assert_eq!(b.audio_track_position(AssetId(4)), Some((3, 3)));
        assert_eq!(b.audio_track_position(AssetId(99)), None);
    }

    #[test]
    fn step_audio_track_respects_wrap_flag() {
        let b = sample_browser();
        assert_eq!(b.step_audio_track(AssetId(1), 1, true), None);
        assert_eq!(b.step_audio_track(AssetId(2), -1, true), Some(AssetId(4)));
        assert_eq!(b.step_audio_track(AssetId(2), -1, false), None);
        assert_eq!(b.step_audio_track(AssetId(4), 1, true), Some(AssetId(2)));
        assert_eq!(b.step_audio_track(AssetId(4), 1, false), None);
        assert_eq!(b.step_audio_track(AssetId(2), 1, false), Some(AssetId(3)));
        assert_eq!(b.step_audio_track(AssetId(3), -1, false), Some(AssetId(2)));
    }

    #[test]
    fn flat_view_collects_nested_media_and_skips_folders() {
        let root = std::env::temp_dir().join(format!(
            "refcanvas-flat-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sub = root.join("sub").join("deep");
        std::fs::create_dir_all(&sub).expect("mkdir");
        std::fs::write(root.join("top.png"), b"a").expect("write");
        std::fs::write(sub.join("nested.jpg"), b"b").expect("write");

        let paths = SharedPathMap::default();
        let mut browser = BrowserState::default();
        browser.open_dir(root.clone(), false, &paths);
        assert_eq!(browser.folders.len(), 1);
        assert_eq!(browser.media.len(), 1);

        browser.set_flat_view(true, &paths);
        assert!(browser.folders.is_empty());
        assert_eq!(browser.media.len(), 2);

        browser.set_flat_view(false, &paths);
        assert_eq!(browser.folders.len(), 1);
        assert_eq!(browser.media.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_folder_and_rename_entry_validate_and_update() {
        let root = std::env::temp_dir().join(format!(
            "refcanvas-fsops-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let paths = SharedPathMap::default();
        let mut browser = BrowserState::default();
        browser.open_dir(root.clone(), false, &paths);

        assert!(browser.create_folder("bad/name", &paths).is_err());
        assert!(browser.create_folder("   ", &paths).is_err());
        let created = browser.create_folder("refs", &paths).expect("create");
        assert!(created.is_dir());
        assert_eq!(browser.folders.len(), 1);
        assert!(browser.create_folder("refs", &paths).is_err());

        assert!(browser.rename_entry(&created, "bad:name", &paths).is_err());
        let renamed = browser
            .rename_entry(&created, "characters", &paths)
            .expect("rename");
        assert!(renamed.is_dir());
        assert!(!created.exists());
        assert_eq!(browser.folders[0].name, "characters");

        let _ = std::fs::remove_dir_all(&root);
    }
}
