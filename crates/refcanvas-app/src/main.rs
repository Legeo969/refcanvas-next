//! RefCanvas Next 入口：winit 0.30 事件循环 + wgpu DX12 画布 + egui 叠加层。
//!
//! M1 装配：主窗口与 DX12 设备、画布渲染与状态栏、后台解码池、拖入图片异步上屏。
//! M2 装配：SQLite 索引、后台线程扫描入库、磁盘缩略图缓存与视口优先调度、Eagle 资产抽屉。
//! M3 装配：scRGB HDR 交换链、EXR 解码与实时 3D LUT 仿色。
//! M4 装配：PureRef 径向菜单 / 无模式裁切 / 像素吸色 / Figma 磁吸 / Markdown 便签、
//! Win32 透明穿透与置顶、多独立白板窗口（共享同一 `wgpu::Device` 与解码线程池）、
//! 全局热键 / 剪贴板粘贴 / 回收站删除 / OLE 源文件拖出。
//!
//! 线程模型：渲染线程独占全部 UI/视图状态；后台线程只通过 `crossbeam-channel`
//! 收发 `BackendCommand` / `BackendEvent`（见执行计划书 2.1 条，无全局共享状态）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_icon;
mod backend_events;
mod board;
mod bridge_http;
mod browser;
mod gpu_init;
mod interaction_apply;
mod library;
mod media_preview;
mod render_loop;
mod workspace_store;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use refcanvas_core::db::Database;
use refcanvas_core::scanner::{CancelToken, IndexOptions, scan_and_index};
use refcanvas_core::{AssetId, BackendCommand, BackendEvent, BoardItemId, RequestId};
use refcanvas_media::cache::ViewportScheduler;
use refcanvas_media::{AssetPathProvider, DecodePool, SharedPathMap};
use refcanvas_render::{Camera, SurfaceInit, SurfaceRenderer, TextureKey};
use refcanvas_ui::{CameraAction, DrawerAsset, GestureController, UiState};
use refcanvas_win::shell::{self, GlobalHotkey};
use refcanvas_win::window::WindowChromeState;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use board::Board;
use gpu_init::GpuShared;
use library::Library;

/// 抽屉缩略图目标长边（与 `refcanvas-ui::drawer::THUMBNAIL_EDGE` 对齐）。
const DRAWER_THUMB_EDGE: u32 = refcanvas_ui::drawer::THUMBNAIL_EDGE;
/// 每帧最多向解码池提交的抽屉请求数：其余留在调度器里，滚动时可随时取消。
const MAX_SUBMISSIONS_PER_FRAME: usize = 8;
/// 搓帧预览的独立资产 id 命名空间起点（避开库 id 与本地 id）。
const SCRUB_ASSET_ID_BASE: u64 = 1 << 50;
/// 磁吸阈值（屏幕逻辑像素），应用层按当前缩放换算成世界坐标。
const SNAP_THRESHOLD_PX: f32 = 7.0;
/// 多窗口级联偏移（逻辑像素），避免新窗口完全盖住已有窗口。
const WINDOW_CASCADE_PX: f64 = 32.0;

/// 命令行参数。
struct Args {
    /// `--smoke-frames N`：渲染 N 帧后自动退出（用于无人工介入的冒烟验证）。
    smoke_frames: Option<u32>,
    /// `--open <path>`：启动时载入一张本地图片（等价于拖入窗口）。
    open: Option<PathBuf>,
    /// `--scan <dir>`：启动后在后台线程扫描并索引该目录。
    scan: Option<PathBuf>,
    /// `--drawer`：启动时直接展开资产抽屉（便于冒烟验证与截图）。
    drawer: bool,
    /// `--windows N`：启动时同时打开 N 个独立白板窗口（多窗口冒烟验证）。
    windows: usize,
}

fn parse_args() -> Args {
    let mut smoke_frames = None;
    let mut open = None;
    let mut scan = None;
    let mut drawer = false;
    let mut windows = 1_usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--smoke-frames" {
            smoke_frames = args.next().and_then(|value| value.parse().ok());
        } else if arg == "--open" {
            open = args.next().map(PathBuf::from);
        } else if arg == "--scan" {
            scan = args.next().map(PathBuf::from);
        } else if arg == "--drawer" {
            drawer = true;
        } else if arg == "--windows" {
            windows = args
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1)
                .clamp(1, 8);
        }
    }
    Args {
        smoke_frames,
        open,
        scan,
        drawer,
        windows,
    }
}

fn main() {
    let args = parse_args();
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("无法创建事件循环: {err}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App::new(args);
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("事件循环异常退出: {err}");
        std::process::exit(1);
    }
}

fn apply_camera_action(camera: &mut Camera, action: CameraAction) {
    match action {
        CameraAction::PanScreen(delta) => camera.pan_by_screen_delta(delta),
        CameraAction::ZoomAt { anchor, factor } => camera.zoom_at_screen(anchor, factor),
        CameraAction::FocusRect { min, max } => camera.focus_world_rect(min, max, 0.9),
        CameraAction::Reset => camera.reset(),
    }
}

fn asset_of_key(key: &TextureKey) -> AssetId {
    match key {
        TextureKey::Thumbnail { asset, .. }
        | TextureKey::Full { asset }
        | TextureKey::Tile { asset, .. } => *asset,
    }
}

/// 一条在途请求的落地目标：某窗口的白板纹理 / 抽屉缩略图 / 搓帧预览。
#[derive(Debug, Clone, Copy)]
enum PendingTarget {
    /// 上传到指定窗口渲染器的纹理池。
    Board {
        /// 目标窗口。
        window: WindowId,
        /// 目标纹理键。
        key: TextureKey,
    },
    /// 作为抽屉卡片缩略图（同时回写磁盘缓存）。
    Drawer(AssetId),
    /// 作为序列搓帧预览。
    Scrub {
        /// 序列资产。
        asset_id: AssetId,
        /// 帧号。
        frame: u32,
    },
}

/// 选中条目的 CPU 像素缓存（吸色放大镜采样用，仅保留当前选中项一份）。
struct PixelCache {
    asset: AssetId,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

/// 条目四角手柄等比缩放状态。
#[derive(Debug, Clone, Copy)]
struct ItemResize {
    item: BoardItemId,
    center_world: [f32; 2],
    start_dist: f32,
    start_scale: [f32; 2],
}

/// 条目拖动状态（主键按住条目拖动 + Figma 磁吸）。
#[derive(Debug, Clone, Copy)]
struct ItemDrag {
    item: BoardItemId,
    /// 按下时的世界坐标（用于计算累计位移）。
    grab_world: [f32; 2],
    /// 按下时条目的世界中心。
    start_position: [f32; 2],
    /// 本帧是否真的移动过。
    moved: bool,
}

/// 单个独立参考板槽位（支持多参考板无缝切换，各自保存画布条目与相机视角）。
struct BoardSlot {
    board: Board,
    camera: Camera,
}

/// 单个白板窗口的全部独占状态（渲染线程独占，不使用全局共享状态）。
struct BoardWindow {
    window: Arc<Window>,
    renderer: SurfaceRenderer,
    ui: UiState,
    /// 本窗口独占的 egui 输入桥（与 `self.ui.context()` 一一绑定，杜绝多窗口事件串台）。
    egui_bridge: egui_winit::State,
    camera: Camera,
    gestures: GestureController,
    board: Board,
    /// 多参考板槽位列表（非活跃板暂存于此，切换时交换）。
    saved_boards: Vec<BoardSlot>,
    /// 当前激活的参考板下标。
    active_board_idx: usize,
    /// 瞬时本地目录浏览器状态。
    browser: browser::BrowserState,
    /// 多格式交互预览控制器（DX12 3D MatCap / 视频搓帧 / PDF 翻页 / 截屏入板）。
    media_preview: media_preview::MediaPreviewController,
    /// 本会话从参考板移除的条目（回收站可一键恢复）。
    trash: Vec<browser::TrashedBoardItem>,
    chrome: WindowChromeState,
    /// 进入无边框真全屏前窗口是否处于最大化状态（退出时按原样恢复）。
    pub(crate) was_maximized_before_fs: bool,
    last_frame: Instant,
    in_flight: HashMap<TextureKey, RequestId>,
    drawer_assets: Vec<DrawerAsset>,
    drawer_revision: u64,
    thumbnails: HashMap<AssetId, egui::TextureHandle>,
    scrub_textures: HashMap<(AssetId, u32), egui::TextureHandle>,
    scrub_preview: HashMap<(AssetId, u32), egui::TextureId>,
    scrub_current: Option<(AssetId, u32)>,
    drawer_visible: Vec<AssetId>,
    drawer_selected: Option<AssetId>,
    drawer_pointer_over: bool,
    frames_rendered: u32,
    status_message: Option<String>,
    pixel_cache: Option<PixelCache>,
    item_drag: Option<ItemDrag>,
    item_resize: Option<ItemResize>,
    /// 本帧磁吸辅助线（写入渲染快照）。
    snap_guides: Vec<refcanvas_core::SnapGuide>,
    /// 本帧像素吸色采样（写入渲染快照）。
    pixel_picker: Option<refcanvas_core::PixelPickerSample>,
    /// 无模式裁切的框选起点（条目本地 UV）。
    crop_anchor: [f32; 2],
    /// 当前激活的 GPU 3D LUT（用于 `.cube` 导出与状态保持）。
    active_lut: Option<refcanvas_color::LutVolume>,
    /// 全局灰度测明度查看开关（`G`）。
    pub(crate) grayscale: bool,
    /// 空地 `Shift+左键拖拽` 框选多选起点（屏幕逻辑像素）。
    pub(crate) marquee_start: Option<[f32; 2]>,
    /// 空地 `Shift+左键拖拽` 框选多选当前点（屏幕逻辑像素）。
    pub(crate) marquee_current: Option<[f32; 2]>,
    /// 直方图示波器缓存键 `(target_item_id, lut_generation)`，避免每帧重算。
    pub(crate) scope_cache_key: Option<(u64, u32)>,
    /// LUT 代际号（每次拟合或重置递增以刷新直方图缓存）。
    pub(crate) lut_generation: u32,
}

/// 应用状态（渲染线程独占，不使用全局 `Arc<Mutex<AppState>>`）。
struct App {
    smoke_frames: Option<u32>,
    open_path: Option<PathBuf>,
    scan_path: Option<PathBuf>,
    drawer_open_at_start: bool,
    window_count: usize,
    /// 共享 GPU 资源（多窗口共享同一 Device / Queue）。
    gpu: Option<GpuShared>,
    /// 全部白板窗口。
    windows: HashMap<WindowId, BoardWindow>,
    /// 窗口创建顺序（第一个是主窗口）。
    order: Vec<WindowId>,
    paths: Arc<SharedPathMap>,
    decode_pool: Option<DecodePool>,
    event_rx: Option<Receiver<BackendEvent>>,
    event_tx: Option<Sender<BackendEvent>>,
    next_request_id: u64,
    pending: HashMap<RequestId, PendingTarget>,
    backend_name: String,
    adapter_name: String,
    library: Option<Library>,
    scan_handle: Option<std::thread::JoinHandle<()>>,
    scheduler: ViewportScheduler,
    library_revision: u64,
    smoke_started: Option<Instant>,
    total_frames: u32,
    hotkeys: Vec<GlobalHotkey>,
    /// 全局热键是否已注册（无窗口句柄时为 false）。
    hotkeys_registered: bool,
    /// 浏览器扩展本地 HTTP 桥接服务（独立后台线程）。
    bridge: Option<bridge_http::BridgeServer>,
    /// 浏览器捕获事件接收端（渲染线程每帧 `try_recv` 消费）。
    bridge_rx: Option<Receiver<bridge_http::BridgeEvent>>,
}

impl App {
    fn new(args: Args) -> Self {
        Self {
            smoke_frames: args.smoke_frames,
            open_path: args.open,
            scan_path: args.scan,
            drawer_open_at_start: args.drawer,
            window_count: args.windows.max(1),
            gpu: None,
            windows: HashMap::new(),
            order: Vec::new(),
            paths: Arc::new(SharedPathMap::default()),
            decode_pool: None,
            event_rx: None,
            event_tx: None,
            next_request_id: 1,
            pending: HashMap::new(),
            backend_name: "未知".to_string(),
            adapter_name: String::new(),
            library: None,
            scan_handle: None,
            scheduler: ViewportScheduler::new(),
            library_revision: 0,
            smoke_started: None,
            total_frames: 0,
            hotkeys: Vec::new(),
            hotkeys_registered: false,
            bridge: None,
            bridge_rx: None,
        }
    }

    /// 下一个请求标识。
    fn next_req_id(&mut self) -> RequestId {
        let id = RequestId(self.next_request_id);
        self.next_request_id += 1;
        id
    }

    /// 向解码池提交一条命令并登记在途请求。
    fn submit(
        &mut self,
        command: BackendCommand,
        req_id: RequestId,
        target: PendingTarget,
    ) -> bool {
        let submitted = self
            .decode_pool
            .as_ref()
            .is_some_and(|pool| pool.submit(command));
        if submitted {
            self.pending.insert(req_id, target);
        }
        submitted
    }

    /// 在后台线程扫描目录并入库（独立 SQLite 连接，WAL 模式下与主线程读写互不阻塞）。
    fn spawn_scan(&mut self, root: PathBuf) {
        let Some(event_tx) = self.event_tx.clone() else {
            return;
        };
        let db_path = library::default_db_path();
        let status = format!("正在扫描 {} …", root.display());
        self.set_status(status);
        let handle = std::thread::Builder::new()
            .name("refcanvas-scan".to_string())
            .spawn(move || {
                let result = Database::open(&db_path)
                    .map_err(|err| err.to_string())
                    .and_then(|db| {
                        let cancel = CancelToken::new();
                        scan_and_index(
                            &db,
                            &root,
                            &IndexOptions::default(),
                            &cancel,
                            &mut |scanned, indexed| {
                                let _ =
                                    event_tx.send(BackendEvent::ScanProgress { scanned, indexed });
                            },
                        )
                        .map(|_summary| db)
                        .map_err(|err| err.to_string())
                    });
                match result {
                    Ok(_) => {
                        let _ = event_tx.send(BackendEvent::DirectoryUpdated { root });
                    }
                    Err(message) => {
                        let _ = event_tx.send(BackendEvent::BackendError {
                            context: "scan".to_string(),
                            message,
                        });
                    }
                }
            })
            .ok();
        self.scan_handle = handle;
    }

    /// 把状态提示写到所有窗口（状态栏共享同一份后台状态）。
    fn set_status(&mut self, message: impl Into<String>) {
        let message = message.into();
        for bw in self.windows.values_mut() {
            bw.status_message = Some(message.clone());
        }
    }

    /// 主窗口（窗口创建顺序中的第一个）。
    fn primary_window_id(&self) -> Option<WindowId> {
        self.order.first().copied()
    }

    /// 启动时从 `workspace_state.json` 恢复参考板、收藏夹、浏览页多标签与偏好设置。
    fn restore_workspace_into(&mut self, bw: &mut BoardWindow, viewport: [f32; 2]) {
        let Some(ws) = workspace_store::load_workspace(&workspace_store::default_workspace_path())
        else {
            return;
        };
        let app_settings = ws.settings.to_app_settings();
        bw.ui.settings.settings = app_settings.clone();
        apply_settings_to_window(bw, &app_settings);
        if !ws.favorites.is_empty() {
            bw.ui.sidebar.favorites = ws
                .favorites
                .into_iter()
                .map(|(_, path)| path)
                .filter(|path| path.exists())
                .collect();
        }
        if !ws.tabs.is_empty() {
            bw.browser.restore_tabs(ws.tabs, ws.active_tab, &self.paths);
            if let Some(dir) = bw.browser.current_dir.clone() {
                bw.ui.sidebar.active_path = Some(dir);
            }
        }
        if ws.boards.is_empty() {
            return;
        }
        let mut restored_slots = Vec::with_capacity(ws.boards.len());
        let mut board_names = Vec::with_capacity(ws.boards.len());
        for saved in ws.boards {
            let mut slot_board = Board::new();
            for item in saved.items {
                let natural = if refcanvas_media::is_hdr_extension(&item.path) {
                    refcanvas_media::exr_dimensions(&item.path)
                        .ok()
                        .or_else(|| {
                            refcanvas_media::decode_hdr_file(&item.path)
                                .ok()
                                .map(|img| [img.width, img.height])
                        })
                } else {
                    refcanvas_media::image_dimensions(&item.path).ok()
                };
                if let Some(natural) = natural {
                    let asset = slot_board.add_asset(item.path.clone(), natural);
                    self.paths.insert(asset, item.path);
                    slot_board.restore_item(
                        asset,
                        item.position,
                        item.rotation,
                        item.scale,
                        item.crop_uv,
                        item.opacity,
                        item.locked,
                    );
                }
            }
            let mut slot_camera = Camera::new(viewport);
            slot_camera.jump_to(saved.pan, saved.zoom);
            restored_slots.push(BoardSlot {
                board: slot_board,
                camera: slot_camera,
            });
            board_names.push(saved.name);
        }
        if !restored_slots.is_empty() {
            let active_idx = ws.active_board.min(restored_slots.len() - 1);
            bw.board = Board::new();
            bw.camera = Camera::new(viewport);
            bw.saved_boards = restored_slots;
            std::mem::swap(&mut bw.board, &mut bw.saved_boards[active_idx].board);
            std::mem::swap(&mut bw.camera, &mut bw.saved_boards[active_idx].camera);
            bw.active_board_idx = active_idx;
            bw.ui.sidebar.boards = board_names;
            bw.ui.sidebar.active_board = active_idx;
        }
    }
}

/// 将 [`refcanvas_ui::AppSettings`] 实时应用到指定窗口的相机、显存预算与媒体预览设置。
pub(crate) fn apply_settings_to_window(bw: &mut BoardWindow, s: &refcanvas_ui::AppSettings) {
    bw.camera.set_mode(if s.default_damping_smooth {
        refcanvas_core::CameraDampingMode::SpringSmooth
    } else {
        refcanvas_core::CameraDampingMode::InstantZeroDamping
    });
    bw.renderer
        .renderer_mut()
        .set_budget_bytes((s.vram_budget_mb.clamp(256, 4096) as usize) * 1024 * 1024);
    bw.ui.browse.seek_step_secs = s.media_seek_step_secs as f64;
    bw.ui.browse.hud_hide_secs = s.fullscreen_hud_hide_secs as f64;
    bw.media_preview.set_media_speed(s.media_default_speed);
    if bw.media_preview.project().media_loop != s.media_default_loop {
        bw.media_preview.toggle_media_loop();
    }
}

/// 将当前窗口的全部参考板、收藏夹、浏览页标签与偏好设置原子写入 `workspace_state.json`。
pub(crate) fn save_window_workspace(bw: &BoardWindow) -> Result<(), String> {
    let mut boards = Vec::with_capacity(bw.saved_boards.len());
    for idx in 0..bw.saved_boards.len() {
        let (board_ref, cam_ref) = if idx == bw.active_board_idx {
            (&bw.board, &bw.camera)
        } else {
            (&bw.saved_boards[idx].board, &bw.saved_boards[idx].camera)
        };
        let name = bw
            .ui
            .sidebar
            .boards
            .get(idx)
            .cloned()
            .unwrap_or_else(|| format!("参考板 {:02}", idx + 1));
        let items = board_ref
            .items()
            .iter()
            .filter_map(|it| {
                let path = board_ref.asset(it.asset)?.path.clone();
                Some(workspace_store::SavedBoardItem {
                    path,
                    position: it.position,
                    rotation: it.rotation,
                    scale: it.scale,
                    crop_uv: it.crop_uv,
                    opacity: it.opacity,
                    locked: it.locked,
                })
            })
            .collect();
        boards.push(workspace_store::SavedBoard {
            name,
            pan: cam_ref.pan(),
            zoom: cam_ref.zoom(),
            items,
        });
    }
    let favorites = bw
        .ui
        .sidebar
        .favorites
        .iter()
        .map(|p| {
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            (label, p.clone())
        })
        .collect();
    let (tabs, active_tab) = bw.browser.tabs_snapshot();
    let ws = workspace_store::SavedWorkspace {
        active_board: bw.active_board_idx,
        boards,
        favorites,
        tabs,
        active_tab,
        settings: workspace_store::SavedSettings::from(&bw.ui.settings.settings),
    };
    workspace_store::save_workspace(&workspace_store::default_workspace_path(), &ws)
}

impl App {
    /// 打开一个白板窗口：多窗口共享同一 `wgpu::Device` / 队列 / 解码线程池 / 索引库。
    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> Option<WindowId> {
        let first_window = self.gpu.is_none();
        let cascade = self.order.len() as f64 * WINDOW_CASCADE_PX;
        let attributes = Window::default_attributes()
            .with_decorations(false)
            .with_window_icon(app_icon::window_icon())
            .with_title(if first_window {
                "RefCanvas Next".to_string()
            } else {
                format!("RefCanvas Next — 白板 {}", self.order.len() + 1)
            })
            .with_inner_size(winit::dpi::LogicalSize::new(1440.0, 900.0))
            .with_position(winit::dpi::LogicalPosition::new(
                48.0 + cascade,
                48.0 + cascade,
            ));
        // 去掉底层 GDI 重定向位图，避免最大化/还原时露白底或黑底。
        #[cfg(windows)]
        let attributes = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes.with_no_redirection_bitmap(true)
        };
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(err) => {
                eprintln!("创建窗口失败: {err}");
                return None;
            }
        };

        // 首次打开窗口时初始化共享 GPU 与 egui 输入桥；后续窗口直接复用。
        let scale = window.scale_factor() as f32;
        let (gpu, surface) = match self.gpu.clone() {
            Some(gpu) => {
                // 后续窗口复用共享 Device，只额外创建自己的交换链表面。
                let surface = match gpu.surface_for(&window) {
                    Ok(surface) => surface,
                    Err(err) => {
                        eprintln!("创建窗口表面失败: {err}");
                        return None;
                    }
                };
                (gpu, surface)
            }
            None => match gpu_init::init_gpu(window.clone()) {
                Ok((shared, surface)) => {
                    self.backend_name = shared.backend_name.clone();
                    self.adapter_name = shared.adapter_name.clone();
                    println!(
                        "RefCanvas Next 启动：后端 {} | 适配器 {}",
                        self.backend_name, self.adapter_name
                    );
                    self.gpu = Some(shared.clone());
                    (shared, surface)
                }
                Err(err) => {
                    eprintln!("初始化 GPU 失败: {err}");
                    event_loop.exit();
                    return None;
                }
            },
        };
        let size = surface.size;
        let mut camera = Camera::new([size[0] as f32 / scale, size[1] as f32 / scale]);
        camera.set_viewport([size[0] as f32 / scale, size[1] as f32 / scale]);
        let renderer = SurfaceRenderer::new(SurfaceInit {
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            surface: surface.surface,
            format: surface.format,
            present_mode: surface.present_mode,
            alpha_mode: surface.alpha_mode,
            size,
            vram_budget_bytes: None,
        });
        let id = window.id();
        let mut ui = UiState::new();
        ui.context().set_pixels_per_point(scale);
        let max_texture_side = gpu.device.limits().max_texture_dimension_2d as usize;
        let egui_bridge = egui_winit::State::new(
            ui.context().clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(scale),
            None,
            Some(max_texture_side),
        );
        if self.drawer_open_at_start {
            ui.drawer.set_open(true);
            ui.drawer.advance(1.0);
        }
        let mut browser = browser::BrowserState::default();
        if let Some(first_dir) = ui.sidebar.active_path.clone() {
            browser.open_dir(first_dir, false, &self.paths);
        }
        let viewport = [size[0] as f32 / scale, size[1] as f32 / scale];
        let saved_boards = vec![BoardSlot {
            board: Board::new(),
            camera: Camera::new(viewport),
        }];
        let board_window = BoardWindow {
            window,
            renderer,
            ui,
            egui_bridge,
            camera,
            gestures: GestureController::new(),
            board: Board::new(),
            saved_boards,
            active_board_idx: 0,
            browser,
            media_preview: media_preview::MediaPreviewController::new(
                gpu.device.clone(),
                gpu.queue.clone(),
            ),
            trash: Vec::new(),
            chrome: WindowChromeState::new(),
            was_maximized_before_fs: false,
            last_frame: Instant::now(),
            in_flight: HashMap::new(),
            drawer_assets: Vec::new(),
            drawer_revision: u64::MAX,
            thumbnails: HashMap::new(),
            scrub_textures: HashMap::new(),
            scrub_preview: HashMap::new(),
            scrub_current: None,
            drawer_visible: Vec::new(),
            drawer_selected: None,
            drawer_pointer_over: false,
            frames_rendered: 0,
            status_message: None,
            pixel_cache: None,
            item_drag: None,
            item_resize: None,
            snap_guides: Vec::new(),
            pixel_picker: None,
            crop_anchor: [0.0, 0.0],
            active_lut: None,
            grayscale: false,
            marquee_start: None,
            marquee_current: None,
            scope_cache_key: None,
            lut_generation: 0,
        };
        let mut board_window = board_window;
        if first_window {
            self.restore_workspace_into(&mut board_window, viewport);
        }
        self.windows.insert(id, board_window);
        self.order.push(id);
        Some(id)
    }

    /// 启动全部后台装配（只做一次）：解码池、索引库、热键、初始窗口与扫描。
    fn ensure_started(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_empty() && self.open_window(event_loop).is_none() {
            return;
        }
        if self.event_tx.is_none() {
            let (event_tx, event_rx) = crossbeam_channel::unbounded();
            let paths: Arc<dyn AssetPathProvider> =
                Arc::clone(&self.paths) as Arc<dyn AssetPathProvider>;
            let pool = DecodePool::spawn(event_tx.clone(), paths);
            self.decode_pool = Some(pool);
            self.event_rx = Some(event_rx);
            self.event_tx = Some(event_tx);
            self.smoke_started = Some(Instant::now());
        }
        if self.library.is_none() {
            match Library::open(&library::default_db_path(), &library::default_cache_dir()) {
                Ok(library) => {
                    println!(
                        "资产索引：{} 条（{}）",
                        library.assets().len(),
                        library::default_db_path().display()
                    );
                    self.library = Some(library);
                }
                Err(err) => {
                    self.set_status(format!("打开索引库失败: {err}"));
                }
            }
        }
        if self.bridge.is_none() && self.bridge_rx.is_none() {
            self.start_bridge();
        }
        if !self.hotkeys_ok() {
            // 主窗口句柄传给热键注册：`WM_HOTKEY` 会投递到该窗口的消息队列。
            let hwnd = self
                .primary_window_id()
                .and_then(|id| self.windows.get(&id))
                .map(|bw| hwnd_of(&bw.window))
                .unwrap_or(0);
            match shell::register_hotkeys(hwnd) {
                Ok(list) => {
                    self.hotkeys_registered = !list.is_empty();
                    self.hotkeys = list;
                }
                Err(err) => {
                    eprintln!("全局热键注册失败: {err}");
                }
            }
        }
        if let Some(path) = self.open_path.take() {
            let primary = self.primary_window_id();
            if let Some(window) = primary {
                self.add_dropped_file(window, path);
            }
        }
        if let Some(root) = self.scan_path.take() {
            self.spawn_scan(root);
        }
        // 其余窗口按 `--windows N` 依次打开（共享同一 Device / 解码池）。
        while self.order.len() < self.window_count {
            if self.open_window(event_loop).is_none() {
                break;
            }
        }
    }

    fn hotkeys_ok(&self) -> bool {
        self.hotkeys_registered
    }
}

/// 从 winit 窗口取 Win32 句柄整数值（非 Windows 平台为 0）。
fn hwnd_of(window: &Window) -> isize {
    #[cfg(windows)]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

impl App {
    /// 拖入本地图片：登记路径与原始尺寸，随后由后台池异步解码上屏。
    fn add_dropped_file(&mut self, window_id: WindowId, path: PathBuf) {
        let natural = if refcanvas_media::is_hdr_extension(&path) {
            match refcanvas_media::exr_dimensions(&path).or_else(|_| {
                refcanvas_media::decode_hdr_file(&path).map(|img| [img.width, img.height])
            }) {
                Ok(natural) => natural,
                Err(err) => {
                    self.set_status(format!("无法读取 HDR/EXR {}: {err}", path.display()));
                    return;
                }
            }
        } else {
            match refcanvas_media::image_dimensions(&path) {
                Ok(natural) => natural,
                Err(err) => {
                    self.set_status(format!("无法读取图像 {}: {err}", path.display()));
                    return;
                }
            }
        };
        if let Some(library) = self.library.as_mut() {
            match library.index_file(&path, natural) {
                Ok(_) => self.library_revision = self.library_revision.wrapping_add(1),
                Err(err) => {
                    eprintln!("索引失败 {}: {err}", path.display());
                }
            }
        }
        let Some(bw) = self.windows.get_mut(&window_id) else {
            return;
        };
        // 本地新建资产（拖入 / 粘贴）：登记进白板资产表，并把磁盘路径写入解码池路径表。
        let asset = bw.board.add_asset(path.clone(), natural);
        self.paths.insert(asset, path);
        let center = bw.camera.pan();
        let item = bw.board.add_item(asset, center);
        bw.board.select(Some(item));
        let name = bw
            .board
            .asset(asset)
            .and_then(|entry| entry.path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "图像".to_string());
        bw.status_message = Some(format!("已载入 {name}（{}×{}）", natural[0], natural[1]));
    }

    /// 把一张 RGBA8 图片写入磁盘并贴到画布（剪贴板粘贴）。
    fn add_rgba_image(&mut self, window_id: WindowId, width: u32, height: u32, rgba: &[u8]) {
        if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
            self.set_status("剪贴板图像尺寸非法".to_string());
            return;
        }
        let dir = library::default_cache_dir().join("clipboard");
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.set_status(format!("无法创建剪贴板目录: {err}"));
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|dur| dur.as_millis())
            .unwrap_or(0);
        let path = dir.join(format!("clipboard-{stamp}.png"));
        let image = refcanvas_media::DecodedImage {
            width,
            height,
            pixels: rgba[..(width as usize * height as usize * 4)].to_vec(),
        };
        match refcanvas_media::encode_png(&image) {
            Ok(bytes) => {
                if let Err(err) = std::fs::write(&path, bytes) {
                    self.set_status(format!("写入剪贴板图片失败: {err}"));
                    return;
                }
            }
            Err(err) => {
                self.set_status(format!("编码剪贴板图片失败: {err}"));
                return;
            }
        }
        self.add_dropped_file(window_id, path);
        if let Some(bw) = self.windows.get_mut(&window_id) {
            bw.status_message = Some(format!("已粘贴剪贴板图片（{width}×{height}）"));
        }
    }

    /// 把资产库里的资产放到画布上，生成一个 `BoardItem`。
    fn drop_asset_to_canvas(
        &mut self,
        window_id: WindowId,
        asset_id: AssetId,
        screen: Option<[f32; 2]>,
    ) {
        let Some(asset) = self.library.as_ref().and_then(|lib| lib.asset(asset_id)) else {
            return;
        };
        let path = asset.preview_path().to_path_buf();
        let name = asset.name.clone();
        let natural = match refcanvas_media::image_dimensions(&path) {
            Ok(natural) => natural,
            Err(err) => {
                self.set_status(format!("无法读取 {}: {err}", path.display()));
                return;
            }
        };
        self.paths.insert(asset_id, path.clone());
        let Some(bw) = self.windows.get_mut(&window_id) else {
            return;
        };
        bw.board.register_asset(asset_id, path, natural);
        let world = match screen {
            Some(screen) => bw.camera.screen_to_world(screen),
            None => bw.camera.pan(),
        };
        let item = bw.board.add_item(asset_id, world);
        bw.board.select(Some(item));
        bw.status_message = Some(format!(
            "已从抽屉放入画布：{name}（{}×{}）",
            natural[0], natural[1]
        ));
    }

    /// 索引库版本变化时，为每个窗口重建抽屉卡片快照（5000+ 资产下避免每帧重复克隆字符串）。
    fn sync_drawer_assets(&mut self) {
        let library = self.library.as_ref();
        let revision = self.library_revision;
        for bw in self.windows.values_mut() {
            if bw.drawer_revision == revision {
                continue;
            }
            bw.drawer_assets = match library {
                Some(library) => backend_events::build_drawer_assets(library, &bw.thumbnails),
                None => Vec::new(),
            };
            bw.drawer_revision = revision;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        App::new(Args {
            smoke_frames: None,
            open: None,
            scan: None,
            drawer: false,
            windows: 1,
        })
    }

    #[test]
    fn new_app_has_no_windows_and_clean_request_state() {
        let mut app = test_app();
        assert!(app.windows.is_empty());
        assert!(app.primary_window_id().is_none());
        assert!(app.gpu.is_none());
        assert!(app.decode_pool.is_none());
        assert!(!app.hotkeys_registered);
        let first = app.next_req_id();
        let second = app.next_req_id();
        assert_ne!(first, second);
        assert_eq!(first, RequestId(1));
        assert_eq!(second, RequestId(2));
        assert!(app.pending.is_empty());
    }

    #[test]
    fn window_count_is_clamped_to_supported_range() {
        let args = Args {
            smoke_frames: None,
            open: None,
            scan: None,
            drawer: false,
            windows: 3,
        };
        let app = App::new(args);
        assert_eq!(app.window_count, 3);
    }
}
