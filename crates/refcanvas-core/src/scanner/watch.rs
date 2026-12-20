//! `notify` 目录监听 + 300ms 节流（debounce）聚合。
//!
//! 网络盘 / 大目录在批量拷贝时事件会爆发式到达，这里用固定窗口聚合：
//! 窗口内没有新事件才把累积的变更一次性抛给上层入库。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};

use super::ScanError;

/// 节流窗口：最后一次事件之后静默 300ms 才输出。
pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(300);

/// 变更类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 新增。
    Created,
    /// 修改。
    Modified,
    /// 删除。
    Removed,
}

/// 一次节流窗口聚合出的目录变更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryChange {
    /// 被监听的根目录。
    pub root: PathBuf,
    /// 新增 / 修改的路径（排序去重）。
    pub changed: Vec<PathBuf>,
    /// 删除的路径（排序去重）。
    pub removed: Vec<PathBuf>,
    /// 窗口内聚合的原始事件数。
    pub events: usize,
}

/// 纯逻辑节流器（与系统监听解耦，便于单元测试）。
#[derive(Debug, Clone)]
pub struct Debouncer {
    root: PathBuf,
    window: Duration,
    changed: BTreeSet<PathBuf>,
    removed: BTreeSet<PathBuf>,
    events: usize,
    last_event: Option<Instant>,
}

impl Debouncer {
    /// 新建节流器。
    pub fn new(root: impl Into<PathBuf>, window: Duration) -> Self {
        Self {
            root: root.into(),
            window,
            changed: BTreeSet::new(),
            removed: BTreeSet::new(),
            events: 0,
            last_event: None,
        }
    }

    /// 当前窗口内是否还有未输出的变更。
    pub fn has_pending(&self) -> bool {
        self.events > 0
    }

    /// 推入一条事件；同一路径的后到事件覆盖先到事件。
    pub fn push(&mut self, kind: ChangeKind, path: &Path, now: Instant) {
        match kind {
            ChangeKind::Removed => {
                self.changed.remove(path);
                self.removed.insert(path.to_path_buf());
            }
            ChangeKind::Created | ChangeKind::Modified => {
                self.removed.remove(path);
                self.changed.insert(path.to_path_buf());
            }
        }
        self.events += 1;
        self.last_event = Some(now);
    }

    /// 若静默窗口已过则取出聚合结果；否则返回 `None`。
    pub fn take_ready(&mut self, now: Instant) -> Option<DirectoryChange> {
        if !self.has_pending() {
            return None;
        }
        let last = self.last_event.unwrap_or(now);
        if now.saturating_duration_since(last) < self.window {
            return None;
        }
        self.flush()
    }

    /// 立即取出当前累积的变更（忽略静默窗口）。
    pub fn flush(&mut self) -> Option<DirectoryChange> {
        if !self.has_pending() {
            return None;
        }
        let change = DirectoryChange {
            root: self.root.clone(),
            changed: std::mem::take(&mut self.changed).into_iter().collect(),
            removed: std::mem::take(&mut self.removed).into_iter().collect(),
            events: std::mem::take(&mut self.events),
        };
        self.last_event = None;
        Some(change)
    }
}

/// 已挂载目录的后台监听器（`notify` + [`Debouncer`]）。
pub struct DirectoryWatcher {
    watcher: Option<notify::RecommendedWatcher>,
    rx: Receiver<notify::Result<notify::Event>>,
    debouncer: Debouncer,
}

impl DirectoryWatcher {
    /// 开始监听 `root`；`recursive` 决定是否递归子目录。
    pub fn start(root: &Path, recursive: bool) -> Result<Self, ScanError> {
        let (tx, rx) = channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let _ = tx.send(event);
            })
            .map_err(|source| ScanError::Watch {
                path: root.display().to_string(),
                source,
            })?;
        watcher
            .watch(
                root,
                if recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                },
            )
            .map_err(|source| ScanError::Watch {
                path: root.display().to_string(),
                source,
            })?;
        Ok(Self {
            watcher: Some(watcher),
            rx,
            debouncer: Debouncer::new(root, DEBOUNCE_WINDOW),
        })
    }

    /// 被监听的根目录。
    pub fn root(&self) -> &Path {
        &self.debouncer.root
    }

    /// 排空底层事件并检查节流窗口；有可输出变更时返回聚合结果。
    pub fn poll(&mut self, now: Instant) -> Option<DirectoryChange> {
        while let Ok(event) = self.rx.try_recv() {
            let Ok(event) = event else { continue };
            let kind = classify(&event.kind);
            for path in &event.paths {
                self.debouncer.push(kind, path, now);
            }
        }
        self.debouncer.take_ready(now)
    }

    /// 以当前时刻调用 [`DirectoryWatcher::poll`]。
    pub fn poll_now(&mut self) -> Option<DirectoryChange> {
        self.poll(Instant::now())
    }

    /// 停止监听（丢弃底层 watcher）。
    pub fn stop(&mut self) {
        self.watcher.take();
    }
}

fn classify(kind: &EventKind) -> ChangeKind {
    match kind {
        EventKind::Remove(_) => ChangeKind::Removed,
        EventKind::Create(_) => ChangeKind::Created,
        _ => ChangeKind::Modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_debouncer_waits_for_quiet_window() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new("D:/refs", DEBOUNCE_WINDOW);
        assert!(!debouncer.has_pending());
        assert!(debouncer.take_ready(start).is_none());

        debouncer.push(ChangeKind::Created, Path::new("D:/refs/a.png"), start);
        debouncer.push(
            ChangeKind::Modified,
            Path::new("D:/refs/b.png"),
            start + Duration::from_millis(200),
        );
        // 距最后一次事件仅 100ms，未到 300ms 静默窗口。
        assert!(
            debouncer
                .take_ready(start + Duration::from_millis(300))
                .is_none()
        );
        // 静默满 300ms 才输出，并且把两次事件聚合为一次。
        let change = debouncer
            .take_ready(start + Duration::from_millis(500))
            .expect("debounced change");
        assert_eq!(change.root, PathBuf::from("D:/refs"));
        assert_eq!(change.events, 2);
        assert_eq!(
            change.changed,
            vec![
                PathBuf::from("D:/refs/a.png"),
                PathBuf::from("D:/refs/b.png")
            ]
        );
        assert!(change.removed.is_empty());
        assert!(!debouncer.has_pending());
    }

    #[test]
    fn scanner_debouncer_latest_event_wins_for_same_path() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new("D:/refs", DEBOUNCE_WINDOW);
        debouncer.push(ChangeKind::Created, Path::new("D:/refs/a.png"), start);
        debouncer.push(
            ChangeKind::Removed,
            Path::new("D:/refs/a.png"),
            start + Duration::from_millis(50),
        );
        let change = debouncer.flush().expect("flushed change");
        assert!(change.changed.is_empty(), "同路径后到的删除覆盖新增");
        assert_eq!(change.removed, vec![PathBuf::from("D:/refs/a.png")]);
        assert_eq!(change.events, 2);
    }

    #[test]
    fn scanner_watcher_reports_new_file_within_timeout() {
        let dir = std::env::temp_dir()
            .join("refcanvas-core-scanner-tests")
            .join("watch-live");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");

        let mut watcher = DirectoryWatcher::start(&dir, true).expect("start watcher");
        assert_eq!(watcher.root(), dir.as_path());

        let created = dir.join("dropped.png");
        std::fs::write(&created, b"hello").expect("write file");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = None;
        while Instant::now() < deadline {
            if let Some(change) = watcher.poll_now() {
                found = Some(change);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let change = found.expect("watcher must report the new file within 5s");
        assert!(
            change
                .changed
                .iter()
                .any(|path| path.file_name() == created.file_name()),
            "unexpected change set: {:?}",
            change.changed
        );
        watcher.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
