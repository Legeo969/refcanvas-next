//! 后台解码工作池：`std::thread` 调度 + `rayon` 线程池执行阻塞解码，通过 `crossbeam-channel` 收发。
//!
//! 主线程经 [`DecodePool::submit`] 发送 [`BackendCommand`]，工作线程把不可变 [`BackendEvent`]
//! 发回应用注入的 `event_tx`（见执行计划书 2.1 条）。
//! 本池消费 `RequestThumbnail` / `RequestFullOrTile` / `CancelRequests`，其余命令由后续里程碑的
//! Worker 处理。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crossbeam_channel::{Receiver, Sender};
use refcanvas_core::{AssetId, BackendCommand, BackendEvent, RequestId};

use crate::decode::{self, DecodedImage};

/// 整图解码的源尺寸上限：超过则先等比降采样，避免一次性占用过高内存。
pub const MAX_FULL_IMAGE_EDGE: u32 = 8192;

/// 资产 ID -> 磁盘路径解析器（由应用层注入，Worker 不持有业务状态）。
pub trait AssetPathProvider: Send + Sync {
    /// 返回资产对应的磁盘路径。
    fn path_for(&self, asset: AssetId) -> Option<PathBuf>;
}

/// 线程安全的 `AssetId -> PathBuf` 表，应用层用它向 Worker 提供路径。
#[derive(Debug, Default)]
pub struct SharedPathMap {
    paths: RwLock<HashMap<AssetId, PathBuf>>,
}

impl SharedPathMap {
    /// 登记一个资产路径。
    pub fn insert(&self, asset: AssetId, path: PathBuf) {
        if let Ok(mut map) = self.paths.write() {
            map.insert(asset, path);
        }
    }

    /// 查询一个资产路径。
    pub fn get(&self, asset: AssetId) -> Option<PathBuf> {
        self.paths.read().ok()?.get(&asset).cloned()
    }

    /// 移除一个资产路径。
    pub fn remove(&self, asset: AssetId) {
        if let Ok(mut map) = self.paths.write() {
            map.remove(&asset);
        }
    }

    /// 当前登记的资产数量。
    pub fn len(&self) -> usize {
        self.paths.read().map(|map| map.len()).unwrap_or(0)
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AssetPathProvider for SharedPathMap {
    fn path_for(&self, asset: AssetId) -> Option<PathBuf> {
        self.paths
            .read()
            .ok()
            .and_then(|map| map.get(&asset).cloned())
    }
}

enum DecodeKind {
    Thumbnail(u32),
    FullOrTile(Option<[u32; 4]>),
}

struct DecodeJob {
    req_id: RequestId,
    asset_id: AssetId,
    kind: DecodeKind,
}

/// 后台解码工作池句柄。
///
/// 拥有调度线程的 [`std::thread::JoinHandle`]；`Drop` 时关闭命令通道并等待线程退出。
pub struct DecodePool {
    command_tx: Option<Sender<BackendCommand>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl DecodePool {
    /// 启动解码工作池；解码事件通过 `event_tx` 回传，命令通过 [`DecodePool::submit`] 发送。
    pub fn spawn(event_tx: Sender<BackendEvent>, paths: Arc<dyn AssetPathProvider>) -> Self {
        let (command_tx, command_rx) = crossbeam_channel::unbounded();
        let handle = std::thread::Builder::new()
            .name("refcanvas-decode-dispatch".to_string())
            .spawn(move || dispatch_loop(command_rx, event_tx, paths))
            .ok();
        Self {
            command_tx: Some(command_tx),
            handle,
        }
    }

    /// 提交一条解码命令（非阻塞）。
    pub fn submit(&self, command: BackendCommand) -> bool {
        self.command_tx
            .as_ref()
            .is_some_and(|tx| tx.send(command).is_ok())
    }

    /// 取消一批请求（非阻塞）。
    pub fn cancel(&self, req_ids: Vec<RequestId>) -> bool {
        self.submit(BackendCommand::CancelRequests { req_ids })
    }
}

impl Drop for DecodePool {
    fn drop(&mut self) {
        // 关闭命令通道，让调度线程的 recv() 立刻返回 Err 并退出。
        self.command_tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn dispatch_loop(
    command_rx: Receiver<BackendCommand>,
    event_tx: Sender<BackendEvent>,
    paths: Arc<dyn AssetPathProvider>,
) {
    let threads = default_worker_threads();
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|idx| format!("refcanvas-decode-{idx}"))
        .build()
    else {
        return;
    };
    let cancelled: Arc<Mutex<HashSet<RequestId>>> = Arc::new(Mutex::new(HashSet::new()));
    while let Ok(command) = command_rx.recv() {
        dispatch(command, &pool, &event_tx, &paths, &cancelled);
    }
    // 等待所有在途解码任务结束，避免事件发送端提前断开。
    pool.broadcast(|_| {});
}

/// 默认解码线程数：物理并行度的一半，限制在 1..=4，避免超大图并发解码吃爆内存。
fn default_worker_threads() -> usize {
    let available = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (available / 2).clamp(1, 4)
}

fn dispatch(
    command: BackendCommand,
    pool: &rayon::ThreadPool,
    event_tx: &Sender<BackendEvent>,
    paths: &Arc<dyn AssetPathProvider>,
    cancelled: &Arc<Mutex<HashSet<RequestId>>>,
) {
    match command {
        BackendCommand::CancelRequests { req_ids } => {
            if let Ok(mut set) = cancelled.lock() {
                set.extend(req_ids);
            }
        }
        BackendCommand::RequestThumbnail {
            req_id,
            asset_id,
            target_edge,
        } => schedule(
            DecodeJob {
                req_id,
                asset_id,
                kind: DecodeKind::Thumbnail(target_edge),
            },
            pool,
            event_tx.clone(),
            Arc::clone(paths),
            Arc::clone(cancelled),
        ),
        BackendCommand::RequestFullOrTile {
            req_id,
            asset_id,
            tile_rect,
        } => schedule(
            DecodeJob {
                req_id,
                asset_id,
                kind: DecodeKind::FullOrTile(tile_rect),
            },
            pool,
            event_tx.clone(),
            Arc::clone(paths),
            Arc::clone(cancelled),
        ),
        // M1 不处理的命令（扫描/仿色/脚本/导出）由后续里程碑 Worker 接管。
        _ => {}
    }
}

fn schedule(
    job: DecodeJob,
    pool: &rayon::ThreadPool,
    event_tx: Sender<BackendEvent>,
    paths: Arc<dyn AssetPathProvider>,
    cancelled: Arc<Mutex<HashSet<RequestId>>>,
) {
    pool.spawn(move || {
        if take_cancelled(&cancelled, job.req_id) {
            return;
        }
        let event = execute(&job, paths.as_ref());
        if take_cancelled(&cancelled, job.req_id) {
            return;
        }
        if let Some(event) = event {
            let _ = event_tx.send(event);
        }
    });
}

fn execute(job: &DecodeJob, paths: &dyn AssetPathProvider) -> Option<BackendEvent> {
    let Some(path) = paths.path_for(job.asset_id) else {
        return Some(BackendEvent::BackendError {
            context: format!("decode {}", job.asset_id),
            message: format!("no path registered for {}", job.asset_id),
        });
    };
    match job.kind {
        DecodeKind::Thumbnail(edge) => {
            if is_audio_extension(&path) {
                return None;
            }
            Some(match decode_any_thumbnail(&path, edge) {
                Ok(decoded) => BackendEvent::DecodedImageReady {
                    req_id: job.req_id,
                    asset_id: job.asset_id,
                    width: decoded.width,
                    height: decoded.height,
                    is_hdr: false,
                    pixels: Arc::from(decoded.pixels.into_boxed_slice()),
                    tile_rect: None,
                },
                Err(message) => BackendEvent::BackendError {
                    context: format!("thumb {}", job.asset_id),
                    message: format!("{}: {message}", path.display()),
                },
            })
        }
        DecodeKind::FullOrTile(None) => {
            if crate::hdr_decode::is_hdr_extension(&path) {
                match crate::hdr_decode::decode_hdr_file(&path) {
                    Ok(hdr) => {
                        let pixels = hdr.to_rgba16f_bytes();
                        return Some(BackendEvent::DecodedImageReady {
                            req_id: job.req_id,
                            asset_id: job.asset_id,
                            width: hdr.width,
                            height: hdr.height,
                            is_hdr: true,
                            pixels: Arc::from(pixels.into_boxed_slice()),
                            tile_rect: None,
                        });
                    }
                    Err(err) => {
                        return Some(BackendEvent::BackendError {
                            context: format!("decode hdr {}", job.asset_id),
                            message: format!("{}: {err}", path.display()),
                        });
                    }
                }
            }
            Some(
                match decode::decode_file(&path)
                    .map(|img| decode::fit_within(&img, MAX_FULL_IMAGE_EDGE))
                {
                    Ok(decoded) => BackendEvent::DecodedImageReady {
                        req_id: job.req_id,
                        asset_id: job.asset_id,
                        width: decoded.width,
                        height: decoded.height,
                        is_hdr: false,
                        pixels: Arc::from(decoded.pixels.into_boxed_slice()),
                        tile_rect: None,
                    },
                    Err(err) => BackendEvent::BackendError {
                        context: format!("decode {}", job.asset_id),
                        message: format!("{}: {err}", path.display()),
                    },
                },
            )
        }
        DecodeKind::FullOrTile(Some(rect)) => Some(match decode::decode_region(&path, rect) {
            Ok(decoded) => BackendEvent::DecodedImageReady {
                req_id: job.req_id,
                asset_id: job.asset_id,
                width: decoded.width,
                height: decoded.height,
                is_hdr: false,
                pixels: Arc::from(decoded.pixels.into_boxed_slice()),
                tile_rect: Some(rect),
            },
            Err(err) => BackendEvent::BackendError {
                context: format!("decode {}", job.asset_id),
                message: format!("{}: {err}", path.display()),
            },
        }),
    }
}

/// 统一多格式缩略图解码：支持常规图片、EXR/HDR、视频（FFmpeg 抽帧）与 PDF（Pdfium 首页渲染）。
fn decode_any_thumbnail(path: &Path, edge: u32) -> Result<DecodedImage, String> {
    if crate::hdr_decode::is_hdr_extension(path) {
        let hdr = crate::hdr_decode::decode_hdr_file(path).map_err(|e| e.to_string())?;
        let sdr = hdr.to_rgba8_tonemapped(0.0);
        return Ok(decode::fit_within(&sdr, edge));
    }
    if crate::preview_3d_doc::is_pdf_path(path) {
        let page =
            crate::preview_3d_doc::render_pdf_first_page(path, edge).map_err(|e| e.to_string())?;
        return Ok(decode::fit_within(&page.image, edge));
    }
    if is_video_extension(path) {
        if let Ok(img) = crate::player::decode_video_thumbnail_mf(path, edge) {
            return Ok(decode::fit_within(&img, edge));
        }
        let png = crate::ffmpeg::thumbnail_png(path, 15, edge, 4_000)
            .or_else(|_| crate::ffmpeg::thumbnail_png(path, 0, edge, 4_000))
            .map_err(|e| e.to_string())?;
        let img = decode::decode_bytes(&png).map_err(|e| e.to_string())?;
        return Ok(decode::fit_within(&img, edge));
    }
    decode::decode_thumbnail(path, edge).map_err(|e| e.to_string())
}

fn is_audio_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma"
    )
}

fn is_video_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "mxf" | "wmv"
    )
}

fn take_cancelled(cancelled: &Mutex<HashSet<RequestId>>, req_id: RequestId) -> bool {
    cancelled
        .lock()
        .map(|mut set| set.remove(&req_id))
        .unwrap_or(false)
}

/// 同步解码单个资产的缩略图（供测试与压测直接调用）。
pub fn decode_asset_thumbnail(
    path: &Path,
    target_edge: u32,
) -> Result<DecodedImage, decode::DecodeError> {
    decode::decode_thumbnail(path, target_edge)
}

/// 把整图限制在 [`MAX_FULL_IMAGE_EDGE`] 以内（超大图先降采样）。
pub fn limit_source_edge(image: &DecodedImage) -> DecodedImage {
    decode::fit_within(image, MAX_FULL_IMAGE_EDGE)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::decode::{encode_png, gradient_rgb};

    struct TestPool {
        pool: DecodePool,
        events: Receiver<BackendEvent>,
        paths: Arc<SharedPathMap>,
    }

    fn spawn_pool() -> TestPool {
        let (event_tx, events) = crossbeam_channel::unbounded();
        let paths = Arc::new(SharedPathMap::default());
        let pool = DecodePool::spawn(event_tx, Arc::clone(&paths) as Arc<dyn AssetPathProvider>);
        TestPool {
            pool,
            events,
            paths,
        }
    }

    fn write_test_png(name: &str, width: u32, height: u32) -> PathBuf {
        let dir = std::env::temp_dir().join("refcanvas-media-tests");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(name);
        std::fs::write(
            &path,
            encode_png(&gradient_rgb(width, height)).expect("encode"),
        )
        .expect("write");
        path
    }

    fn recv_events(
        events: &Receiver<BackendEvent>,
        expected: usize,
        timeout: Duration,
    ) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        let deadline = std::time::Instant::now() + timeout;
        while out.len() < expected {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match events.recv_timeout(remaining) {
                Ok(event) => out.push(event),
                Err(_) => break,
            }
        }
        out
    }

    #[test]
    fn shared_path_map_resolves_registered_assets() {
        let map = SharedPathMap::default();
        assert!(map.is_empty());
        map.insert(AssetId(1), PathBuf::from("a.png"));
        assert_eq!(map.path_for(AssetId(1)), Some(PathBuf::from("a.png")));
        assert_eq!(map.path_for(AssetId(2)), None);
        map.remove(AssetId(1));
        assert!(map.is_empty());
    }

    #[test]
    fn worker_decodes_thumbnail_asynchronously() {
        let test = spawn_pool();
        let path = write_test_png("worker-thumb.png", 400, 200);
        test.paths.insert(AssetId(7), path.clone());

        assert!(test.pool.submit(BackendCommand::RequestThumbnail {
            req_id: RequestId(1),
            asset_id: AssetId(7),
            target_edge: 100,
        }));

        let events = recv_events(&test.events, 1, Duration::from_secs(10));
        assert_eq!(events.len(), 1, "expected exactly one decode event");
        match &events[0] {
            BackendEvent::DecodedImageReady {
                req_id,
                asset_id,
                width,
                height,
                is_hdr,
                pixels,
                tile_rect,
            } => {
                assert_eq!(*req_id, RequestId(1));
                assert_eq!(*asset_id, AssetId(7));
                assert_eq!((*width, *height), (100, 50));
                assert!(!*is_hdr);
                assert_eq!(pixels.len(), 100 * 50 * 4);
                assert_eq!(*tile_rect, None);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn worker_decodes_full_image_and_tile_region() {
        let test = spawn_pool();
        let path = write_test_png("worker-full.png", 64, 32);
        test.paths.insert(AssetId(9), path.clone());

        assert!(test.pool.submit(BackendCommand::RequestFullOrTile {
            req_id: RequestId(2),
            asset_id: AssetId(9),
            tile_rect: None,
        }));
        assert!(test.pool.submit(BackendCommand::RequestFullOrTile {
            req_id: RequestId(3),
            asset_id: AssetId(9),
            tile_rect: Some([32, 0, 512, 512]),
        }));

        let events = recv_events(&test.events, 2, Duration::from_secs(10));
        assert_eq!(events.len(), 2);
        let mut saw_full = false;
        let mut saw_tile = false;
        for event in events {
            if let BackendEvent::DecodedImageReady {
                req_id,
                width,
                height,
                tile_rect,
                pixels,
                ..
            } = event
            {
                match req_id {
                    RequestId(2) => {
                        assert_eq!((width, height), (64, 32));
                        assert_eq!(tile_rect, None);
                        saw_full = true;
                    }
                    RequestId(3) => {
                        // 越界分块被夹紧到源图边界。
                        assert_eq!((width, height), (32, 32));
                        assert_eq!(tile_rect, Some([32, 0, 512, 512]));
                        assert_eq!(pixels.len(), 32 * 32 * 4);
                        saw_tile = true;
                    }
                    other => panic!("unexpected req id {other:?}"),
                }
            }
        }
        assert!(saw_full && saw_tile);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn worker_reports_missing_asset_as_backend_error() {
        let test = spawn_pool();
        assert!(test.pool.submit(BackendCommand::RequestThumbnail {
            req_id: RequestId(4),
            asset_id: AssetId(404),
            target_edge: 256,
        }));
        let events = recv_events(&test.events, 1, Duration::from_secs(10));
        assert_eq!(events.len(), 1);
        assert!(
            matches!(&events[0], BackendEvent::BackendError { context, .. } if context.contains("404"))
        );
    }

    #[test]
    fn cancelled_request_does_not_emit_event() {
        let test = spawn_pool();
        let path = write_test_png("worker-cancel.png", 200, 200);
        test.paths.insert(AssetId(11), path.clone());

        assert!(test.pool.cancel(vec![RequestId(5)]));
        assert!(test.pool.submit(BackendCommand::RequestThumbnail {
            req_id: RequestId(5),
            asset_id: AssetId(11),
            target_edge: 64,
        }));
        // 取消先于任务执行到达，因此不应收到事件。
        let events = recv_events(&test.events, 1, Duration::from_millis(500));
        assert!(
            events.is_empty(),
            "cancelled request must not emit events: {events:?}"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn audio_thumbnail_request_is_silently_skipped() {
        let test = spawn_pool();
        let names = [
            "sample.m4a",
            "sample.MP3",
            "sample.wav",
            "sample.flac",
            "sample.ogg",
            "sample.aac",
            "sample.opus",
            "sample.wma",
        ];
        for (idx, name) in names.iter().enumerate() {
            let asset_id = AssetId(1000 + idx as u64);
            test.paths.insert(asset_id, PathBuf::from(name));
            assert!(is_audio_extension(Path::new(name)));
            assert!(test.pool.submit(BackendCommand::RequestThumbnail {
                req_id: RequestId(200 + idx as u64),
                asset_id,
                target_edge: 256,
            }));
        }
        assert!(!is_audio_extension(Path::new("photo.png")));
        assert!(!is_audio_extension(Path::new("clip.mp4")));

        let events = recv_events(&test.events, 1, Duration::from_millis(400));
        assert!(
            events.is_empty(),
            "audio thumbnail requests must not emit events or errors: {events:?}"
        );
    }

    #[test]
    fn pool_drop_joins_worker_thread() {
        let test = spawn_pool();
        assert!(test.pool.submit(BackendCommand::CancelRequests {
            req_ids: vec![RequestId(1)]
        }));
        drop(test);
    }
}
