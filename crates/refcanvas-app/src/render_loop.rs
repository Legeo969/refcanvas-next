//! winit 事件循环与每帧渲染：无边框窗口调度、多窗口路由、独立 egui 输入桥、交互与合成。
//!
//! 每个窗口独立一套 UI / `egui_winit::State` / 相机 / 白板 / 渲染器状态；
//! 共享的只有 `wgpu::Device`、解码线程池与索引库（见执行计划书 2.1 / 3.2 节）。

use std::path::PathBuf;
use std::time::Instant;

use refcanvas_core::{AssetId, AssetKind, BackendCommand, BoardItemId, SnapGuideAxis};
use refcanvas_render::Camera;
use refcanvas_render::scene::build_draw_requests;
use refcanvas_render::{EguiFrame, ItemDrawRequest};
use refcanvas_ui::{
    BoardTool, CanvasOverlayData, ColorBoardCandidate, DrawerOutput, GestureController,
    StatusBarState, WorkspaceMode, hit_test,
};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::board::Board;
use crate::browser::TrashedBoardItem;
use crate::{
    App, BoardSlot, BoardWindow, DRAWER_THUMB_EDGE, ItemResize, PendingTarget, apply_camera_action,
};

/// 单帧渲染后需在窗口放回 `self.windows` 后再执行的跨窗口 / 后台调度动作。
struct DeferredFrameActions {
    drawer: DrawerOutput,
    paste: bool,
    new_window: bool,
    close_window: bool,
    browse_thumb_requests: Vec<AssetId>,
    browse_add_paths: Vec<(PathBuf, bool)>,
    browse_redraw: bool,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.ensure_started(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.windows.get(&window_id).map(|bw| bw.window.clone()) else {
            return;
        };
        if let Some(bw) = self.windows.get_mut(&window_id) {
            let _ = bw.egui_bridge.on_window_event(window.as_ref(), &event);
        }
        match event {
            WindowEvent::CloseRequested => {
                self.close_window(event_loop, window_id);
            }
            WindowEvent::Resized(size) => {
                if size.width == 0 || size.height == 0 {
                    return;
                }
                if let Some(bw) = self.windows.get_mut(&window_id) {
                    bw.renderer.resize(size.width, size.height);
                    let scale = bw.window.scale_factor() as f32;
                    bw.camera
                        .set_viewport([size.width as f32 / scale, size.height as f32 / scale]);
                }
                // 在 WM_SIZE 当下同步重建交换链并提交首帧，消除最大化/还原的空帧闪烁。
                self.render_window(event_loop, window_id);
            }
            WindowEvent::DroppedFile(path) => {
                if path.is_dir() {
                    if let Some(bw) = self.windows.get_mut(&window_id) {
                        bw.browser.open_dir(path.clone(), true, &self.paths);
                        bw.ui.sidebar.active_path = Some(path.clone());
                        bw.ui.sidebar.viewing_trash = false;
                        bw.ui.status.mode = WorkspaceMode::Browse;
                        bw.status_message = Some(format!("正在浏览 {}", path.display()));
                    }
                } else {
                    self.add_dropped_file(window_id, path);
                }
                window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.render_window(event_loop, window_id),
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                if key_event.state == winit::event::ElementState::Pressed
                    && !key_event.repeat
                    && key_event.physical_key
                        == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::F11)
                    && let Some(bw) = self.windows.get_mut(&window_id)
                    && !bw.ui.context().egui_wants_keyboard_input()
                {
                    let enable = bw.window.fullscreen().is_none();
                    set_window_borderless_fullscreen(bw, enable);
                }
                window.request_redraw();
            }
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Moved(_) => {
                window.request_redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 穿透悬浮激活时，以 25ms 轻轮询全局 Alt 键与顶部标题栏安全区；音视频播放时以 16ms 刷新帧与进度。
        let mut any_click_through = false;
        let mut any_media_active = false;
        let mut any_fs_hud_active = false;
        let global_alt = refcanvas_win::window::is_alt_key_down();
        for bw in self.windows.values_mut() {
            if bw.media_preview.poll_playback(bw.ui.context())
                || bw.media_preview.is_media_playing()
            {
                any_media_active = true;
                bw.window.request_redraw();
            }
            if bw.ui.browse.fs_hud_timer_active() {
                any_fs_hud_active = true;
            }
            if bw.chrome.is_click_through() {
                any_click_through = true;
                let want_interactive =
                    global_alt || crate::interaction_apply::is_cursor_in_top_bar(&bw.window);
                if bw.chrome.on_alt(want_interactive) {
                    let _ = crate::interaction_apply::apply_window_chrome(bw);
                    bw.window.request_redraw();
                }
            }
        }
        if any_media_active {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(16),
            ));
        } else if any_click_through {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(25),
            ));
        } else if any_fs_hud_active {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(33),
            ));
        } else {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::Wait);
        }

        // 按需重绘：仅在动画中、有在途后台任务、有未消费事件或冒烟模式下持续刷新，空载不空转 CPU/GPU。
        let global_busy = self.smoke_frames.is_some()
            || !self.pending.is_empty()
            || self.event_rx.as_ref().is_some_and(|rx| !rx.is_empty())
            || self.bridge_rx.as_ref().is_some_and(|rx| !rx.is_empty())
            || self
                .scan_handle
                .as_ref()
                .is_some_and(|handle| !handle.is_finished());

        for bw in self.windows.values() {
            let drawer_animating = bw.ui.drawer.progress() > 0.0 && bw.ui.drawer.progress() < 1.0;
            let window_busy = global_busy
                || bw.camera.is_animating()
                || drawer_animating
                || !bw.in_flight.is_empty()
                || bw.item_drag.is_some()
                || bw.item_resize.is_some()
                || bw.marquee_start.is_some()
                || bw.ui.interaction.radial.is_tracking()
                || bw.media_preview.is_media_playing()
                || bw.ui.browse.fs_hud_timer_active();
            if window_busy {
                bw.window.request_redraw();
            }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(bw) = self
            .primary_window_id()
            .and_then(|id| self.windows.get(&id))
        {
            let _ = crate::save_window_workspace(bw);
        }
        if self.hotkeys_registered {
            let hwnd = self
                .primary_window_id()
                .and_then(|id| self.windows.get(&id))
                .map(|bw| crate::hwnd_of(&bw.window))
                .unwrap_or(0);
            refcanvas_win::shell::unregister_hotkeys(hwnd);
            self.hotkeys_registered = false;
        }
    }
}

impl App {
    /// 关闭一个白板窗口；最后一个窗口关闭时退出事件循环。
    fn close_window(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        if (self.primary_window_id() == Some(window_id) || self.windows.len() == 1)
            && let Some(bw) = self.windows.get(&window_id)
        {
            let _ = crate::save_window_workspace(bw);
        }
        self.windows.remove(&window_id);
        self.order.retain(|id| *id != window_id);
        if self.windows.is_empty() {
            event_loop.exit();
        }
    }

    /// 消费剪贴板粘贴（`Ctrl+V`）与新建窗口（`Ctrl+N`）。
    fn execute_deferred_shortcuts(
        &mut self,
        window_id: WindowId,
        paste: bool,
        new_window: bool,
        event_loop: &ActiveEventLoop,
    ) {
        if paste {
            match refcanvas_win::shell::read_clipboard_image() {
                Ok(Some(image)) => {
                    self.add_rgba_image(window_id, image.width, image.height, &image.rgba);
                }
                Ok(None) => match refcanvas_win::shell::read_clipboard_files() {
                    Ok(paths) if !paths.is_empty() => {
                        for path in paths {
                            self.add_dropped_file(window_id, path);
                        }
                    }
                    Ok(_) => {
                        if let Some(bw) = self.windows.get_mut(&window_id) {
                            bw.status_message = Some("剪贴板里没有图片或文件".to_string());
                        }
                    }
                    Err(err) => {
                        if let Some(bw) = self.windows.get_mut(&window_id) {
                            bw.status_message = Some(format!("读取剪贴板失败: {err}"));
                        }
                    }
                },
                Err(err) => {
                    if let Some(bw) = self.windows.get_mut(&window_id) {
                        bw.status_message = Some(format!("读取剪贴板失败: {err}"));
                    }
                }
            }
        }
        if new_window {
            self.window_count = self.window_count.max(self.order.len() + 1);
            if self.open_window(event_loop).is_none()
                && let Some(bw) = self.windows.get_mut(&window_id)
            {
                bw.status_message = Some("新建窗口失败".to_string());
            }
        }
    }

    /// 三段式安全渲染：
    /// 1. 窗口仍在 `self.windows` 中时消费所有后台事件与索引同步；
    /// 2. 临时取出 `BoardWindow` 执行单窗口 UI、手势、相机与 GPU 合成，然后立刻放回；
    /// 3. 窗口已归位后执行抽屉动作、目录扫描、纹理请求与窗口关闭/新建副作用。
    fn render_window(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        let mut events = Vec::new();
        if let Some(rx) = self.event_rx.as_ref() {
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.handle_backend_event(event);
        }
        self.drain_bridge_events();
        self.sync_drawer_assets();
        let drawer_hint = self.drawer_hint(window_id);

        let Some(mut bw) = self.windows.remove(&window_id) else {
            return;
        };
        let deferred = self.frame_window(&mut bw, drawer_hint, event_loop);
        self.windows.insert(window_id, bw);

        if deferred.close_window {
            self.close_window(event_loop, window_id);
            return;
        }
        let had_browse_work = !deferred.browse_thumb_requests.is_empty()
            || !deferred.browse_add_paths.is_empty()
            || deferred.browse_redraw;
        for asset_id in deferred.browse_thumb_requests {
            let req_id = self.next_req_id();
            let _ = self.submit(
                BackendCommand::RequestThumbnail {
                    req_id,
                    asset_id,
                    target_edge: DRAWER_THUMB_EDGE,
                },
                req_id,
                PendingTarget::Drawer(asset_id),
            );
        }
        for (path, switch_to_board) in deferred.browse_add_paths {
            self.add_dropped_file(window_id, path);
            if switch_to_board && let Some(bw) = self.windows.get_mut(&window_id) {
                bw.ui.sidebar.viewing_trash = false;
                bw.ui.status.mode = WorkspaceMode::Board;
                if let Some((min, max)) = bw.board.focus_rect() {
                    bw.camera.focus_world_rect(min, max, 0.9);
                }
            }
        }
        self.apply_drawer_actions(window_id, &deferred.drawer);
        self.pump_drawer_requests();
        self.request_missing_textures(window_id);
        self.execute_deferred_shortcuts(window_id, deferred.paste, deferred.new_window, event_loop);
        if (had_browse_work
            || !deferred.drawer.actions.is_empty()
            || deferred.paste
            || deferred.new_window)
            && let Some(bw) = self.windows.get(&window_id)
        {
            bw.window.request_redraw();
        }
    }

    /// 单窗口帧主流程：同步状态与叠加层 → `egui` 帧 → 标题栏/侧边栏/悬浮胶囊/手势/缩放 → GPU 合成。
    fn frame_window(
        &mut self,
        bw: &mut BoardWindow,
        drawer_hint: Option<String>,
        event_loop: &ActiveEventLoop,
    ) -> DeferredFrameActions {
        let window = bw.window.clone();
        let now = Instant::now();
        let dt = now
            .duration_since(bw.last_frame)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        bw.last_frame = now;

        // 0. 轮询后台音视频播放器事件（新视频帧 / 进度心跳 / 频谱 / 高清原图）。
        bw.media_preview.poll_playback(bw.ui.context());
        if bw.media_preview.take_audio_ended()
            && let Some(cur_id) = bw.media_preview.active_asset().or(bw.ui.browse.selected)
            && let Some(next_id) = bw.browser.step_audio_track(cur_id, 1, false)
            && let Some(path) = bw.browser.path_of(next_id).map(PathBuf::from)
        {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "音频".to_string());
            bw.ui.browse.selected = Some(next_id);
            bw.media_preview.select_asset_with_autoplay(
                next_id,
                AssetKind::Audio,
                path,
                true,
                bw.ui.context(),
            );
            bw.status_message = Some(format!("自动播放下一首：{name}"));
        }

        // 1. 提前刷新状态栏与画布矢量叠加层数据。
        let fps = bw.ui.tick_fps();
        let vram_used = bw.renderer.renderer().used_bytes();
        let evictions = bw.renderer.renderer().evictions();
        bw.ui.color.hdr_output = bw.renderer.is_hdr();
        bw.ui.color.sdr_white_level = bw.renderer.hdr_config().sdr_white_level;
        bw.ui.color.candidates = bw
            .board
            .items()
            .iter()
            .map(|it| {
                let name = bw
                    .board
                    .asset(it.asset)
                    .and_then(|a| a.path.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("参考图 #{}", it.id.0));
                ColorBoardCandidate { id: it.id.0, name }
            })
            .collect();
        let active_board_name = bw
            .ui
            .sidebar
            .boards
            .get(bw.active_board_idx)
            .cloned()
            .unwrap_or_else(|| "参考板 01".to_string());
        bw.ui.sidebar.trash_count = bw.trash.len();
        if bw.ui.settings.open {
            let (endpoint, token, capture_dir) = if let Some(bridge) = self.bridge.as_ref() {
                (
                    bridge.base_url(),
                    bridge.token().to_string(),
                    bridge.capture_dir().to_string_lossy().into_owned(),
                )
            } else {
                (
                    "未启动".to_string(),
                    String::new(),
                    crate::library::default_cache_dir()
                        .to_string_lossy()
                        .into_owned(),
                )
            };
            bw.ui.settings.bridge_info = refcanvas_ui::BridgeInfo {
                endpoint,
                token,
                capture_dir,
                backend: self.backend_name.clone(),
                hdr_output: bw.renderer.is_hdr(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            };
        }
        if bw.ui.color.open {
            let target_id = bw
                .ui
                .color
                .candidates
                .get(bw.ui.color.target_index)
                .map(|c| BoardItemId(c.id))
                .or_else(|| bw.board.selected());
            let next_key = target_id.map(|id| (id.0, bw.lut_generation));
            if next_key != bw.scope_cache_key {
                bw.scope_cache_key = next_key;
                bw.ui.color.scope_bins = target_id
                    .and_then(|id| bw.board.item(id))
                    .and_then(|it| bw.board.asset(it.asset))
                    .and_then(|asset| compute_scope_bins(&asset.path).ok());
            }
        }
        bw.ui.status = StatusBarState {
            mode: bw.ui.status.mode,
            board_name: active_board_name,
            zoom: bw.camera.zoom(),
            damping_mode: bw.camera.mode(),
            fps,
            vram_used_bytes: vram_used as u64,
            vram_budget_bytes: bw.renderer.renderer().budget_bytes() as u64,
            backend: self.backend_name.clone(),
            item_count: bw.board.item_count(),
            sidebar_open: bw.ui.sidebar.open,
            drawer_open: bw.ui.drawer.is_open(),
            color_open: bw.ui.color.open,
            click_through: bw.chrome.is_click_through(),
            maximized: bw.window.is_maximized(),
            hdr_output: bw.renderer.is_hdr(),
            grayscale: bw.grayscale,
            selected_count: bw.board.selected_count(),
            selected_locked: bw.board.is_selected_locked(),
            selected_opacity: bw.board.selected_opacity(),
            settings_open: bw.ui.settings.open,
            status_message: bw.status_message.clone().or(drawer_hint),
        };
        bw.ui.overlay = build_canvas_overlay(bw);

        // 2. 运行本窗口独占的 egui 帧（投影当前目录浏览器与回收站数据）。
        let raw_input = bw.egui_bridge.take_egui_input(window.as_ref());
        let viewport_width = raw_input
            .screen_rect
            .map(|rect| rect.width())
            .unwrap_or_else(|| bw.camera.viewport()[0].max(1.0));
        let track_idx = bw
            .ui
            .browse
            .selected
            .and_then(|id| bw.browser.audio_track_position(id));
        bw.media_preview.set_audio_track_index(track_idx);
        bw.media_preview
            .set_os_fullscreen(window.fullscreen().is_some());
        let browse_data = bw.browser.project(
            &bw.thumbnails,
            &bw.trash,
            bw.ui.sidebar.viewing_trash,
            bw.media_preview.project(),
        );
        let drawer_assets = std::mem::take(&mut bw.drawer_assets);
        let ui_output = bw.ui.run_frame(raw_input, &drawer_assets, &browse_data, dt);
        bw.drawer_assets = drawer_assets;
        bw.egui_bridge
            .handle_platform_output(window.as_ref(), ui_output.platform_output);

        bw.drawer_visible = ui_output.drawer.visible_assets.clone();
        bw.drawer_pointer_over = ui_output.drawer.pointer_over;

        // 3. 处理 Apple 统一无边框顶部工具栏动作。
        if let Some(next_mode) = ui_output.top_bar.switch_mode {
            bw.ui.status.mode = next_mode;
            bw.ui.sidebar.viewing_trash = false;
            match next_mode {
                WorkspaceMode::Browse => {
                    bw.ui.color.open = false;
                    if bw.browser.current_dir.is_none()
                        && let Some(first) = bw.ui.sidebar.active_path.clone()
                    {
                        bw.browser.open_dir(first, false, &self.paths);
                    }
                }
                WorkspaceMode::Board => {
                    bw.ui.color.open = false;
                }
                WorkspaceMode::ColorMatch => {
                    bw.ui.color.open = true;
                }
            }
        }
        if ui_output.top_bar.toggle_sidebar {
            bw.ui.sidebar.open = !bw.ui.sidebar.open;
        }
        if ui_output.top_bar.toggle_drawer {
            bw.ui.drawer.toggle();
        }
        if ui_output.top_bar.toggle_color || ui_output.board_hud.toggle_color {
            bw.ui.color.toggle();
        }
        if ui_output.top_bar.toggle_click_through || ui_output.board_hud.toggle_click_through {
            Self::toggle_click_through(bw);
        }
        if ui_output.top_bar.toggle_damping || ui_output.board_hud.toggle_damping {
            let next = GestureController::next_damping_mode(bw.camera.mode());
            bw.camera.set_mode(next);
        }
        if ui_output.board_hud.reset_zoom {
            bw.camera.reset();
        }
        if ui_output.top_bar.start_window_drag {
            let _ = bw.window.drag_window();
        }
        if ui_output.top_bar.minimize_window {
            bw.window.set_minimized(true);
        }
        if ui_output.top_bar.toggle_maximize {
            bw.window.set_maximized(!bw.window.is_maximized());
        }

        // 3b. 处理设置中心动作（注意：settings.open 切换已在 UiState::run_frame 内完成，勿重复 toggle）。
        if ui_output.settings.settings_changed || ui_output.settings.reset_defaults {
            let applied = bw.ui.settings.settings.clone();
            crate::apply_settings_to_window(bw, &applied);
            if let Err(err) = crate::save_window_workspace(bw) {
                bw.status_message = Some(format!("保存偏好设置失败: {err}"));
            } else if ui_output.settings.reset_defaults {
                bw.status_message = Some("已恢复默认偏好设置".to_string());
            }
        }
        if ui_output.settings.copy_bridge_token {
            if let Some(bridge) = self.bridge.as_ref() {
                bw.ui.context().copy_text(bridge.token().to_string());
                bw.status_message = Some("已复制浏览器扩展桥接 Token".to_string());
            } else {
                bw.status_message = Some("浏览器扩展桥接服务未启动".to_string());
            }
        }
        if ui_output.settings.open_data_dir {
            let ws_path = crate::workspace_store::default_workspace_path();
            let target = if ws_path.exists() {
                ws_path
            } else {
                crate::library::default_cache_dir()
            };
            match reveal_path_in_explorer(&target) {
                Ok(()) => bw.status_message = Some("已在资源管理器中打开数据目录".to_string()),
                Err(err) => bw.status_message = Some(format!("打开数据目录失败：{err}")),
            }
        }

        // 4. 处理左侧导航栏动作（瞬时打开目录 / 多参考板无缝切换 / 新建参考板 / 回收站）。
        if let Some(dir) = ui_output.sidebar.navigate_dir {
            bw.browser.open_dir(dir.clone(), true, &self.paths);
            bw.ui.sidebar.active_path = Some(dir.clone());
            bw.ui.sidebar.viewing_trash = false;
            bw.ui.status.mode = WorkspaceMode::Browse;
            bw.status_message = Some(format!("正在浏览 {}", dir.display()));
        }
        if ui_output.sidebar.new_board {
            let next_num = bw.saved_boards.len() + 1;
            let name = format!("参考板 {next_num:02}");
            let vp = bw.camera.viewport();
            bw.saved_boards.push(BoardSlot {
                board: Board::new(),
                camera: Camera::new(vp),
            });
            bw.ui.sidebar.boards.push(name.clone());
            let new_idx = bw.saved_boards.len() - 1;
            switch_active_board(bw, new_idx);
            bw.ui.sidebar.active_board = new_idx;
            bw.ui.sidebar.viewing_trash = false;
            bw.ui.status.mode = WorkspaceMode::Board;
            bw.status_message = Some(format!("已新建并切换到 {name}"));
        }
        if let Some(idx) = ui_output.sidebar.select_board {
            switch_active_board(bw, idx);
            bw.ui.sidebar.viewing_trash = false;
            bw.ui.status.mode = WorkspaceMode::Board;
            if let Some(name) = bw.ui.sidebar.boards.get(idx) {
                bw.status_message = Some(format!("已切换到 {name}"));
            }
        }
        if let Some((idx, new_name)) = ui_output.sidebar.rename_board {
            let trimmed = new_name.trim();
            if !trimmed.is_empty() && idx < bw.ui.sidebar.boards.len() {
                bw.ui.sidebar.boards[idx] = trimmed.to_string();
                let _ = crate::save_window_workspace(bw);
                bw.status_message = Some(format!("已重命名参考板：{trimmed}"));
            }
        }
        if let Some(idx) = ui_output.sidebar.delete_board
            && bw.saved_boards.len() > 1
            && idx < bw.saved_boards.len()
            && idx < bw.ui.sidebar.boards.len()
        {
            if idx == bw.active_board_idx {
                let next_idx = if idx + 1 < bw.saved_boards.len() {
                    idx + 1
                } else {
                    idx - 1
                };
                switch_active_board(bw, next_idx);
                bw.saved_boards.remove(idx);
                bw.ui.sidebar.boards.remove(idx);
                if next_idx > idx {
                    bw.active_board_idx -= 1;
                }
            } else {
                bw.saved_boards.remove(idx);
                bw.ui.sidebar.boards.remove(idx);
                if idx < bw.active_board_idx {
                    bw.active_board_idx -= 1;
                }
            }
            bw.ui.sidebar.active_board = bw.active_board_idx;
            let _ = crate::save_window_workspace(bw);
            bw.status_message = Some("已删除参考板".to_string());
        }
        if ui_output.sidebar.open_trash {
            bw.ui.sidebar.viewing_trash = true;
            bw.ui.status.mode = WorkspaceMode::Browse;
        }

        // 4b. 处理全工作区 Apple 浏览器与回收站动作。
        let mut browse_thumb_requests = Vec::new();
        let mut browse_add_paths = Vec::new();
        if let Some(dir) = ui_output.browse.open_dir {
            bw.browser.open_dir(dir.clone(), true, &self.paths);
            bw.ui.sidebar.active_path = Some(dir);
        }
        if ui_output.browse.go_back
            && let Some(dir) = bw.browser.go_back(&self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        if ui_output.browse.go_forward
            && let Some(dir) = bw.browser.go_forward(&self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        if ui_output.browse.go_up
            && let Some(dir) = bw.browser.go_up(&self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        if ui_output.browse.refresh {
            bw.browser.reload(&self.paths);
            bw.status_message = Some("已刷新当前目录".to_string());
        }
        if ui_output.browse.toggle_flat_view {
            bw.ui.browse.flat_view = !bw.ui.browse.flat_view;
            bw.browser
                .set_flat_view(bw.ui.browse.flat_view, &self.paths);
            bw.status_message = Some(if bw.ui.browse.flat_view {
                "已开启子目录展平视图".to_string()
            } else {
                "已关闭子目录展平视图".to_string()
            });
        }
        if let Some(name) = ui_output.browse.create_folder {
            match bw.browser.create_folder(&name, &self.paths) {
                Ok(path) => {
                    let display_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(name);
                    bw.status_message = Some(format!("已新建文件夹：{display_name}"));
                }
                Err(err) => bw.status_message = Some(err),
            }
        }
        if let Some((path, new_name)) = ui_output.browse.rename_path {
            let is_active_preview = bw
                .media_preview
                .active_asset()
                .and_then(|id| bw.browser.path_of(id))
                == Some(path.as_path());
            let is_selected =
                bw.ui.browse.selected.and_then(|id| bw.browser.path_of(id)) == Some(path.as_path());
            if is_active_preview || is_selected {
                bw.media_preview.stop_media();
            }
            match bw.browser.rename_entry(&path, &new_name, &self.paths) {
                Ok(dest) => {
                    let display_name = dest
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(new_name);
                    bw.status_message = Some(format!("已重命名为：{display_name}"));
                }
                Err(err) => bw.status_message = Some(err),
            }
        }
        if let Some(tab_idx) = ui_output.browse.select_tab
            && let Some(dir) = bw.browser.select_tab(tab_idx, &self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        if let Some(tab_idx) = ui_output.browse.close_tab
            && let Some(dir) = bw.browser.close_tab(tab_idx, &self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        if ui_output.browse.new_tab
            && let Some(dir) = bw.browser.new_tab(&self.paths)
        {
            bw.ui.sidebar.active_path = Some(dir);
        }
        let mut browse_redraw = false;
        let mut rendered_3d_thumbs = 0_usize;
        for id in ui_output.browse.request_thumbnails {
            if bw.browser.kind_of(id) == Some(AssetKind::Audio) {
                bw.browser.mark_thumb_requested(id);
                continue;
            }
            if bw.browser.kind_of(id) == Some(AssetKind::Model3D) {
                // 3D 模型缩略图直接走共享 DX12 Viewer3D 离屏渲染，每帧限 2 张保持 60 FPS 流畅滚动。
                if rendered_3d_thumbs >= 2 {
                    browse_redraw = true;
                    continue;
                }
                if bw.browser.mark_thumb_requested(id)
                    && let Some(path) = bw.browser.path_of(id).map(PathBuf::from)
                {
                    if let Some(handle) =
                        bw.media_preview
                            .render_3d_thumbnail(id, &path, bw.ui.context())
                    {
                        bw.thumbnails.insert(id, handle);
                    }
                    rendered_3d_thumbs += 1;
                    browse_redraw = true;
                }
            } else if bw.browser.mark_thumb_requested(id) {
                browse_thumb_requests.push(id);
            }
        }
        if let Some(sel_id) = ui_output.browse.selected_changed
            && let (Some(kind), Some(path)) = (
                bw.browser.kind_of(sel_id),
                bw.browser.path_of(sel_id).map(PathBuf::from),
            )
        {
            bw.media_preview
                .select_asset(sel_id, kind, path, bw.ui.context());
            browse_redraw = true;
        }
        if let Some(delta) = ui_output.browse.orbit_3d {
            bw.media_preview.orbit_3d(delta, bw.ui.context());
            browse_redraw = true;
        }
        if let Some(factor) = ui_output.browse.zoom_3d {
            bw.media_preview.zoom_3d(factor, bw.ui.context());
            browse_redraw = true;
        }
        if let Some(preset) = ui_output.browse.camera_preset_3d {
            bw.media_preview
                .set_camera_preset_3d(preset, bw.ui.context());
            browse_redraw = true;
        }
        if let Some(preset) = ui_output.browse.matcap_preset_3d {
            bw.media_preview
                .set_matcap_preset_3d(preset, bw.ui.context());
            browse_redraw = true;
        }
        if ui_output.browse.toggle_grid_3d {
            bw.media_preview.toggle_grid_3d(bw.ui.context());
            browse_redraw = true;
        }
        if ui_output.browse.toggle_wireframe_3d {
            bw.media_preview.toggle_wireframe_3d(bw.ui.context());
            browse_redraw = true;
        }
        if let Some(frame) = ui_output.browse.seek_video_frame {
            bw.media_preview.seek_video(frame, bw.ui.context());
            browse_redraw = true;
        }
        if ui_output.browse.toggle_media_play {
            bw.media_preview.toggle_media_play();
            browse_redraw = true;
        }
        if let Some(secs) = ui_output.browse.seek_media_secs {
            bw.media_preview.seek_media(secs);
            browse_redraw = true;
        }
        if let Some(delta) = ui_output.browse.seek_media_relative {
            bw.media_preview.seek_media_relative(delta);
            browse_redraw = true;
        }
        if let Some(speed) = ui_output.browse.set_media_speed {
            bw.media_preview.set_media_speed(speed);
            browse_redraw = true;
        }
        if ui_output.browse.toggle_media_loop {
            bw.media_preview.toggle_media_loop();
            browse_redraw = true;
        }
        let audio_step = if ui_output.browse.prev_audio_track {
            Some(-1)
        } else if ui_output.browse.next_audio_track {
            Some(1)
        } else {
            None
        };
        if let Some(delta) = audio_step
            && let Some(cur_id) = bw.media_preview.active_asset().or(bw.ui.browse.selected)
            && let Some(next_id) = bw.browser.step_audio_track(cur_id, delta, true)
            && let Some(path) = bw.browser.path_of(next_id).map(PathBuf::from)
        {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "音频".to_string());
            bw.ui.browse.selected = Some(next_id);
            bw.media_preview.select_asset_with_autoplay(
                next_id,
                AssetKind::Audio,
                path,
                true,
                bw.ui.context(),
            );
            bw.media_preview
                .set_audio_track_index(bw.browser.audio_track_position(next_id));
            bw.status_message = Some(format!(
                "{}：{name}",
                if delta < 0 { "上一首" } else { "下一首" }
            ));
            browse_redraw = true;
        }
        if let Some(active) = ui_output.browse.fullscreen_changed {
            bw.media_preview.set_fullscreen(active, bw.ui.context());
            set_window_borderless_fullscreen(bw, active);
            browse_redraw = true;
        }
        if ui_output.browse.toggle_os_fullscreen {
            let enable = bw.window.fullscreen().is_none();
            set_window_borderless_fullscreen(bw, enable);
            browse_redraw = true;
        }
        if let Some(vol) = ui_output.browse.set_media_volume {
            bw.media_preview.set_media_volume(vol);
            browse_redraw = true;
        }
        if ui_output.browse.toggle_media_mute {
            bw.media_preview.toggle_media_mute();
            browse_redraw = true;
        }
        if ui_output.browse.stop_media {
            bw.media_preview.stop_media();
            browse_redraw = true;
        }
        if let Some(page) = ui_output.browse.seek_pdf_page {
            bw.media_preview.seek_pdf(page, bw.ui.context());
            browse_redraw = true;
        }
        if let Some(switch_to_board) = ui_output.browse.capture_preview_to_board {
            match bw.media_preview.capture_to_png_file() {
                Ok(png_path) => {
                    browse_add_paths.push((png_path, switch_to_board));
                    bw.status_message = Some("已截取当前预览画面并添加到参考板".to_string());
                }
                Err(err) => {
                    bw.status_message = Some(err);
                }
            }
        }
        if let Some((asset_id, switch_to_board)) = ui_output.browse.add_to_board
            && let Some(path) = bw.browser.path_of(asset_id)
        {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "素材".to_string());
            browse_add_paths.push((path.to_path_buf(), switch_to_board));
            bw.status_message = Some(format!("已将 {name} 添加到当前参考板"));
        }
        if let Some(path) = ui_output.browse.copy_path {
            let text = path.to_string_lossy().into_owned();
            bw.ui.context().copy_text(text.clone());
            bw.status_message = Some(format!("已复制路径：{text}"));
        }
        if let Some(path) = ui_output.browse.reveal_in_explorer {
            match reveal_path_in_explorer(&path) {
                Ok(()) => {
                    bw.status_message = Some(format!("已在资源管理器中定位：{}", path.display()));
                }
                Err(err) => {
                    bw.status_message = Some(format!("定位文件失败：{err}"));
                }
            }
        }
        if let Some(path) = ui_output.browse.trash_file {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let is_active_preview = bw
                .media_preview
                .active_asset()
                .and_then(|id| bw.browser.path_of(id))
                == Some(path.as_path());
            let is_selected =
                bw.ui.browse.selected.and_then(|id| bw.browser.path_of(id)) == Some(path.as_path());
            if is_active_preview || is_selected {
                bw.media_preview.stop_media();
            }
            match refcanvas_win::shell::move_to_trash(&path) {
                Ok(()) => {
                    if is_selected {
                        bw.ui.browse.selected = None;
                        if bw.ui.browse.quick_look_open {
                            bw.ui.browse.quick_look_open = false;
                            bw.media_preview.set_fullscreen(false, bw.ui.context());
                            set_window_borderless_fullscreen(bw, false);
                        }
                    }
                    bw.browser.reload(&self.paths);
                    bw.status_message = Some(format!("已移入系统回收站：{name}"));
                    browse_redraw = true;
                }
                Err(err) => {
                    bw.status_message = Some(format!("移入回收站失败：{err}"));
                }
            }
        }
        if let Some(path) = ui_output.browse.drag_out_file {
            match refcanvas_win::shell::drag_files_out(&[path]) {
                Ok(()) => {
                    bw.status_message = Some("已将源文件拖出到外部应用".to_string());
                }
                Err(err) => {
                    bw.status_message = Some(format!("拖出源文件失败：{err}"));
                }
            }
            browse_redraw = true;
        }
        if let Some(trash_idx) = ui_output.browse.restore_trash_index
            && trash_idx < bw.trash.len()
        {
            let restored = bw.trash.remove(trash_idx);
            bw.ui.sidebar.trash_count = bw.trash.len();
            bw.status_message = Some(format!("已将 {} 恢复到当前参考板", restored.name));
            browse_add_paths.push((restored.path, true));
        }
        if ui_output.browse.empty_trash {
            bw.trash.clear();
            bw.ui.sidebar.trash_count = 0;
            bw.status_message = Some("已清空回收站".to_string());
        }

        // 5. 处理参考板悬浮胶囊与缩放胶囊动作。
        if let Some(tool) = ui_output.board_hud.set_tool {
            bw.ui.active_tool = tool;
            bw.status_message = Some(match tool {
                BoardTool::Select => "当前工具：选择与移动（拖四角等比缩放）".to_string(),
                BoardTool::Crop => "当前工具：裁切模式（拖拽框选裁切，Esc 还原）".to_string(),
                BoardTool::Pipette => "当前工具：像素吸色放大镜（悬停取色，左键复制）".to_string(),
            });
        }
        let vp = bw.camera.viewport();
        let vp_center = [vp[0] * 0.5, vp[1] * 0.5];
        if ui_output.board_hud.zoom_in {
            bw.camera.zoom_at_screen(vp_center, 1.25);
        }
        if ui_output.board_hud.zoom_out {
            bw.camera.zoom_at_screen(vp_center, 0.8);
        }
        if ui_output.board_hud.fit_view {
            if let Some((min, max)) = bw.board.focus_rect() {
                bw.camera.focus_world_rect(min, max, 0.9);
            } else {
                bw.camera.reset();
            }
        }
        if ui_output.board_hud.align_row {
            bw.board.push_undo();
            bw.board.align_items_horizontally();
            if let Some((min, max)) = bw.board.focus_rect() {
                bw.camera.focus_world_rect(min, max, 0.9);
            }
            bw.status_message = Some("已水平整齐排列画布参考图".to_string());
        }
        if ui_output.board_hud.align_grid {
            if bw.board.align_grid() {
                if let Some((min, max)) = bw.board.focus_rect() {
                    bw.camera.focus_world_rect(min, max, 0.9);
                }
                let _ = crate::save_window_workspace(bw);
                bw.status_message = Some("已按网格整齐排列未锁定参考图".to_string());
            } else {
                bw.status_message = Some("没有可排列的未锁定参考图".to_string());
            }
        }
        if ui_output.board_hud.align_left {
            if bw.board.align_selected_left() {
                let _ = crate::save_window_workspace(bw);
                bw.status_message = Some("已将选中参考图左对齐".to_string());
            } else {
                bw.status_message = Some("请至少选中两张未锁定参考图后再对齐".to_string());
            }
        }
        if ui_output.board_hud.align_top {
            if bw.board.align_selected_top() {
                let _ = crate::save_window_workspace(bw);
                bw.status_message = Some("已将选中参考图顶对齐".to_string());
            } else {
                bw.status_message = Some("请至少选中两张未锁定参考图后再对齐".to_string());
            }
        }
        if ui_output.board_hud.toggle_grayscale {
            bw.grayscale = !bw.grayscale;
            bw.status_message = Some(if bw.grayscale {
                "已开启画布灰度测明度模式（G）".to_string()
            } else {
                "已关闭画布灰度测明度模式（G）".to_string()
            });
        }
        if ui_output.board_hud.toggle_lock && bw.board.toggle_selected_lock() {
            let locked = bw.board.is_selected_locked();
            let _ = crate::save_window_workspace(bw);
            bw.status_message = Some(if locked {
                "已锁定选中参考图（L 解锁）".to_string()
            } else {
                "已解锁选中参考图".to_string()
            });
        }
        if let Some(opacity) = ui_output.board_hud.set_opacity {
            bw.board.set_selected_opacity(opacity);
        }
        if ui_output.board_hud.export_board_png {
            let out_dir = std::env::var_os("USERPROFILE")
                .map(|p| PathBuf::from(p).join("Desktop"))
                .filter(|p| p.exists())
                .unwrap_or_else(|| crate::library::default_cache_dir().join("exports"));
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let out_path = out_dir.join(format!("refcanvas-board-{stamp}.png"));
            match bw.board.export_composite_png(&out_path) {
                Ok((w, h)) => {
                    let _ = reveal_path_in_explorer(&out_path);
                    bw.status_message = Some(format!(
                        "已导出参考板 PNG：{w}×{h}（{}）",
                        out_path.display()
                    ));
                }
                Err(err) => {
                    bw.status_message = Some(format!("导出参考板 PNG 失败：{err}"));
                }
            }
        }
        if ui_output.board_hud.undo {
            if bw.board.undo() {
                bw.status_message = Some("已撤销上一步画布操作".to_string());
            } else {
                bw.status_message = Some("没有可撤销的画布操作".to_string());
            }
        }
        if ui_output.board_hud.redo {
            if bw.board.redo() {
                bw.status_message = Some("已重做画布操作".to_string());
            } else {
                bw.status_message = Some("没有可重做的画布操作".to_string());
            }
        }
        if ui_output.board_hud.rotate_cw {
            if bw.board.is_selected_locked() {
                bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
            } else if bw.board.rotate_selected_cw() {
                bw.status_message = Some("已顺时针旋转选中参考图 90°".to_string());
            }
        }
        if ui_output.board_hud.bring_front && bw.board.bring_selected_to_front() {
            bw.status_message = Some("已将选中参考图置顶".to_string());
        }
        if ui_output.board_hud.send_back && bw.board.send_selected_to_back() {
            bw.status_message = Some("已将选中参考图置底".to_string());
        }
        if ui_output.board_hud.save_workspace {
            match crate::save_window_workspace(bw) {
                Ok(()) => bw.status_message = Some("已保存当前工作区工程".to_string()),
                Err(err) => bw.status_message = Some(format!("保存工作区失败: {err}")),
            }
        }
        if ui_output.board_hud.new_note {
            let note = bw.ui.interaction.notes.create(
                "# 新便签\n- 双击切换到纯文本编辑",
                [vp_center[0] - 120.0, vp_center[1] - 80.0],
            );
            bw.status_message = Some(format!("已新建便签 {note}"));
        }

        // 6. 实时同步仿色与曝光参数到 GPU 渲染器（含一键 3D LUT 拟合、重置与 .cube 导出）。
        bw.renderer.set_exposure(ui_output.color.exposure);
        let target_lut_size = if ui_output.color.lut_size == 65 {
            65_u32
        } else {
            33_u32
        };
        if let Some((target_id, ref_id)) = ui_output.color.fit_lut {
            let target_path = bw
                .board
                .item(BoardItemId(target_id))
                .and_then(|it| bw.board.asset(it.asset))
                .map(|a| a.path.clone());
            let ref_path = bw
                .board
                .item(BoardItemId(ref_id))
                .and_then(|it| bw.board.asset(it.asset))
                .map(|a| a.path.clone());
            match (target_path, ref_path) {
                (Some(tp), Some(rp)) => {
                    match (decode_image_for_lut(&tp), decode_image_for_lut(&rp)) {
                        (Ok(src), Ok(rf)) => match refcanvas_color::fit_color_match_rgba8(
                            &src.pixels,
                            [src.width, src.height],
                            &rf.pixels,
                            [rf.width, rf.height],
                            target_lut_size,
                        ) {
                            Ok(lut) => {
                                bw.renderer.renderer_mut().upload_lut(&lut);
                                bw.active_lut = Some(lut);
                                bw.lut_generation = bw.lut_generation.wrapping_add(1);
                                bw.ui.color.lut_ready = true;
                                if bw.ui.color.lut_strength <= 0.01 {
                                    bw.ui.color.lut_strength = 1.0;
                                }
                                bw.ui.color.split_enabled = true;
                                let msg = format!(
                                    "已拟合 {target_lut_size}³ 3D LUT 并实时上屏（拖动分屏线对比）"
                                );
                                bw.ui.color.status = Some(msg.clone());
                                bw.status_message = Some(msg);
                            }
                            Err(err) => {
                                let msg = format!("3D LUT 拟合失败: {err}");
                                bw.ui.color.status = Some(msg.clone());
                                bw.status_message = Some(msg);
                            }
                        },
                        (Err(err), _) | (_, Err(err)) => {
                            let msg = format!("解码仿色源图失败: {err}");
                            bw.ui.color.status = Some(msg.clone());
                            bw.status_message = Some(msg);
                        }
                    }
                }
                _ => {
                    bw.ui.color.status = Some("请在参考板中至少放置两张有效图片".to_string());
                }
            }
        }
        if ui_output.color.reset_lut {
            let identity = refcanvas_color::LutVolume::identity(target_lut_size);
            bw.renderer.renderer_mut().upload_lut(&identity);
            bw.active_lut = None;
            bw.lut_generation = bw.lut_generation.wrapping_add(1);
            bw.ui.color.lut_ready = false;
            bw.ui.color.split_enabled = false;
            bw.ui.color.status = Some("已重置为单位 LUT".to_string());
            bw.status_message = Some("已重置 GPU 3D LUT".to_string());
        }
        if ui_output.color.export_cube {
            if let Some(lut) = bw.active_lut.as_ref() {
                let export_lut = resample_lut_if_needed(lut, target_lut_size);
                let out_dir = std::env::var_os("USERPROFILE")
                    .map(|p| PathBuf::from(p).join("Desktop"))
                    .filter(|p| p.exists())
                    .unwrap_or_else(crate::library::default_cache_dir);
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let out_path =
                    out_dir.join(format!("RefCanvas_LUT_{target_lut_size}_{stamp}.cube"));
                match refcanvas_color::write_cube_file(
                    &out_path,
                    Some("RefCanvas Next 3D LUT"),
                    &export_lut,
                ) {
                    Ok(()) => {
                        let text = out_path.to_string_lossy().into_owned();
                        bw.ui.context().copy_text(text.clone());
                        let msg = format!("已导出 {target_lut_size}³ .cube 并复制路径：{text}");
                        bw.ui.color.status = Some(msg.clone());
                        bw.status_message = Some(msg);
                    }
                    Err(err) => {
                        let msg = format!("导出 .cube 失败: {err}");
                        bw.ui.color.status = Some(msg.clone());
                        bw.status_message = Some(msg);
                    }
                }
            } else {
                bw.ui.color.status = Some("请先点击「一键拟合 3D LUT」后再导出".to_string());
            }
        }

        // 7. M4 交互：径向菜单 / 吸色复制 / 便签 / Alt 临时接管。
        bw.ui.interaction.radial_target = bw.board.selected();
        self.apply_interaction(bw, &ui_output.interaction, viewport_width);

        // 采集非文本焦点下的快捷键（粘贴 / 新建窗口 / 撤销重做 / 旋转层级 / 保存 / Delete）。
        let typing = bw.ui.context().egui_wants_keyboard_input();
        let over_ui = bw.ui.context().egui_wants_pointer_input();
        let in_board_mode =
            bw.ui.status.mode != WorkspaceMode::Browse && !bw.ui.sidebar.viewing_trash;
        let (
            shortcut_paste,
            shortcut_new_window,
            delete_pressed,
            double_clicked_pos,
            shortcut_undo,
            shortcut_redo,
            shortcut_save,
            shortcut_rotate,
            shortcut_front,
            shortcut_back,
            shortcut_drag_out,
            shortcut_grayscale,
            shortcut_lock,
            shift_down,
        ) = if typing {
            (
                false, false, false, None, false, false, false, false, false, false, false, false,
                false, false,
            )
        } else {
            bw.ui.context().input(|input| {
                let dbl = if !over_ui
                    && input
                        .pointer
                        .button_double_clicked(egui::PointerButton::Primary)
                {
                    input.pointer.interact_pos().map(|p| [p.x, p.y])
                } else {
                    None
                };
                (
                    input.modifiers.command && input.key_pressed(egui::Key::V),
                    input.modifiers.command && input.key_pressed(egui::Key::N),
                    in_board_mode
                        && (input.key_pressed(egui::Key::Delete)
                            || input.key_pressed(egui::Key::Backspace)),
                    dbl,
                    in_board_mode
                        && input.modifiers.command
                        && !input.modifiers.shift
                        && input.key_pressed(egui::Key::Z),
                    in_board_mode
                        && input.modifiers.command
                        && (input.key_pressed(egui::Key::Y)
                            || (input.modifiers.shift && input.key_pressed(egui::Key::Z))),
                    input.modifiers.command && input.key_pressed(egui::Key::S),
                    in_board_mode && !input.modifiers.command && input.key_pressed(egui::Key::R),
                    in_board_mode
                        && !input.modifiers.command
                        && input.key_pressed(egui::Key::CloseBracket),
                    in_board_mode
                        && !input.modifiers.command
                        && input.key_pressed(egui::Key::OpenBracket),
                    in_board_mode
                        && input.modifiers.command
                        && input.modifiers.shift
                        && input.key_pressed(egui::Key::D),
                    in_board_mode && !input.modifiers.command && input.key_pressed(egui::Key::G),
                    in_board_mode && !input.modifiers.command && input.key_pressed(egui::Key::L),
                    input.modifiers.shift,
                )
            })
        };
        if shortcut_drag_out
            && let Some(sel) = bw.board.selected()
            && let Some(item) = bw.board.item(sel)
            && let Some(path) = self.paths.get(item.asset)
        {
            match refcanvas_win::shell::drag_files_out(&[path]) {
                Ok(()) => {
                    bw.status_message = Some("已将源文件拖出到外部应用".to_string());
                }
                Err(err) => {
                    bw.status_message = Some(format!("拖出源文件失败：{err}"));
                }
            }
        }
        if shortcut_undo && bw.board.undo() {
            bw.status_message = Some("已撤销上一步画布操作（Ctrl+Z）".to_string());
        }
        if shortcut_redo && bw.board.redo() {
            bw.status_message = Some("已重做画布操作（Ctrl+Y）".to_string());
        }
        if shortcut_save {
            match crate::save_window_workspace(bw) {
                Ok(()) => bw.status_message = Some("已保存工作区工程（Ctrl+S）".to_string()),
                Err(err) => bw.status_message = Some(format!("保存工作区失败: {err}")),
            }
        }
        if shortcut_grayscale {
            bw.grayscale = !bw.grayscale;
            bw.status_message = Some(if bw.grayscale {
                "已开启画布灰度测明度模式（G）".to_string()
            } else {
                "已关闭画布灰度测明度模式（G）".to_string()
            });
        }
        if shortcut_lock && bw.board.toggle_selected_lock() {
            let locked = bw.board.is_selected_locked();
            let _ = crate::save_window_workspace(bw);
            bw.status_message = Some(if locked {
                "已锁定选中参考图（按 L 解锁）".to_string()
            } else {
                "已解锁选中参考图（L）".to_string()
            });
        }
        if shortcut_rotate {
            if bw.board.is_selected_locked() {
                bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
            } else if bw.board.rotate_selected_cw() {
                bw.status_message = Some("已顺时针旋转选中参考图 90°（R）".to_string());
            }
        }
        if shortcut_front && bw.board.bring_selected_to_front() {
            bw.status_message = Some("已将选中参考图置顶（]）".to_string());
        }
        if shortcut_back && bw.board.send_selected_to_back() {
            bw.status_message = Some("已将选中参考图置底（[）".to_string());
        }
        if delete_pressed && let Some(sel) = bw.board.selected() {
            if bw.board.item(sel).is_some_and(|i| i.locked) {
                bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
            } else {
                if let Some(item) = bw.board.item(sel)
                    && let Some(path) = self.paths.get(item.asset)
                {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "参考图".to_string());
                    let from_board = bw
                        .ui
                        .sidebar
                        .boards
                        .get(bw.active_board_idx)
                        .cloned()
                        .unwrap_or_else(|| "参考板 01".to_string());
                    bw.trash.push(TrashedBoardItem {
                        name,
                        path,
                        from_board,
                    });
                    bw.ui.sidebar.trash_count = bw.trash.len();
                }
                bw.board.push_undo();
                bw.board.remove_item(sel);
                bw.status_message = Some("已移入回收站（原始磁盘文件未删除）".to_string());
            }
        }
        if let Some(screen) = double_clicked_pos {
            let world = bw.camera.screen_to_world(screen);
            let targets = bw.board.hit_targets();
            if let Some(hit) = hit_test(&targets, world)
                && let Some(item) = bw.board.item(hit).cloned()
            {
                bw.board.select(Some(hit));
                let (min, max) = bw.board.item_bounds(&item);
                bw.camera.focus_world_rect(min, max, 0.85);
            }
        }
        let paste = shortcut_paste || ui_output.top_bar.paste_clipboard;
        let new_window = shortcut_new_window || ui_output.top_bar.new_window;

        // 8. 画布手势抑制判断。
        let mut canvas_input = ui_output.canvas_input.clone();
        let suppress = bw.drawer_pointer_over
            || bw.ui.interaction.crop.is_active()
            || ui_output.interaction.picker_held;
        if suppress {
            canvas_input.drag_delta = [0.0, 0.0];
            canvas_input.scroll_y = 0.0;
            canvas_input.primary_pressed = None;
            canvas_input.click = None;
        }
        let primary_down = bw
            .ui
            .context()
            .input(|input| input.pointer.button_down(egui::PointerButton::Primary));

        // 9. 主键按下：优先检测是否命中选中项的四角缩放手柄，否则拾取条目（支持 Shift+Click 多选与 Shift+空地拖拽框选）。
        if let Some(screen) = canvas_input.primary_pressed {
            if !shift_down
                && bw.board.selected_count() == 1
                && let Some(resize) = try_begin_corner_resize(bw, screen)
            {
                bw.board.push_undo();
                bw.item_resize = Some(resize);
            } else {
                let world = bw.camera.screen_to_world(screen);
                let targets = bw.board.hit_targets();
                let hit = hit_test(&targets, world);
                if let Some(item) = hit {
                    if shift_down {
                        bw.board.toggle_select(item);
                    } else if !(bw.board.selected_count() > 1
                        && bw.board.selected_ids().contains(&item))
                    {
                        bw.board.select(Some(item));
                    }
                    if bw.board.selected_ids().contains(&item) {
                        if bw.board.item(item).is_some_and(|s| s.locked) {
                            bw.status_message = Some("该参考图已锁定（按 L 解锁）".to_string());
                        } else {
                            bw.board.push_undo();
                            App::begin_item_drag(bw, item, world);
                        }
                    }
                } else if shift_down {
                    bw.marquee_start = Some(screen);
                    bw.marquee_current = Some(screen);
                } else {
                    bw.board.clear_selection();
                }
            }
        }

        // 10. 框选多选、四角等比缩放与条目磁吸拖动优先于画布平移。
        if let Some(start_screen) = bw.marquee_start {
            if let Some(pointer) = canvas_input.pointer {
                bw.marquee_current = Some(pointer);
            }
            canvas_input.drag_delta = [0.0, 0.0];
            if !primary_down {
                let end_screen = bw.marquee_current.unwrap_or(start_screen);
                let a = bw.camera.screen_to_world(start_screen);
                let b = bw.camera.screen_to_world(end_screen);
                let count = bw.board.select_in_world_rect(a, b);
                bw.marquee_start = None;
                bw.marquee_current = None;
                bw.status_message = Some(if count > 0 {
                    format!("已框选 {count} 张参考图")
                } else {
                    "框选区域内没有参考图".to_string()
                });
            }
        } else if let Some(resize) = bw.item_resize {
            if let Some(pointer) = canvas_input.pointer {
                let world = bw.camera.screen_to_world(pointer);
                let dx = world[0] - resize.center_world[0];
                let dy = world[1] - resize.center_world[1];
                let dist = (dx * dx + dy * dy).sqrt().max(1.0);
                let ratio = (dist / resize.start_dist.max(1.0)).clamp(0.05, 20.0);
                bw.board.set_scale(
                    resize.item,
                    [resize.start_scale[0] * ratio, resize.start_scale[1] * ratio],
                );
            }
            canvas_input.drag_delta = [0.0, 0.0];
        } else if bw.item_drag.is_some() {
            self.update_item_drag(bw, &canvas_input);
            canvas_input.drag_delta = [0.0, 0.0];
        }
        if !primary_down {
            bw.item_resize = None;
            App::end_item_drag(bw);
        }

        // 11. 相机手势（空白处左键/中键平移、光标锚定缩放、Space 聚焦）。
        let focus_rect = bw.board.focus_rect();
        let viewport = bw.camera.viewport();
        let actions = bw.gestures.handle(&canvas_input, viewport, focus_rect);
        for action in actions {
            apply_camera_action(&mut bw.camera, action);
        }

        // 12. 裁切工具（悬浮工具栏切换或按住 C）与像素吸色（悬浮工具栏切换或按住 S）。
        let crop_held = !typing
            && (bw.ui.active_tool == BoardTool::Crop
                || bw.ui.context().input(|input| input.key_down(egui::Key::C)));
        self.update_crop(bw, crop_held, primary_down);
        let picker_held = !typing
            && (bw.ui.active_tool == BoardTool::Pipette
                || bw
                    .ui
                    .context()
                    .input(|input| !input.modifiers.command && input.key_down(egui::Key::S)));
        self.update_magnifier(bw, picker_held);

        bw.camera.step(dt);

        // 13. 生成渲染快照与绘制请求（注入实时 3D LUT 强度与分屏线）。
        let camera = bw.camera.transform();
        let scene_items = bw.board.scene_items();
        let mut draws: Vec<ItemDrawRequest> = build_draw_requests(&scene_items, &camera);
        let lut_strength = if ui_output.color.lut_enabled {
            ui_output.color.lut_strength
        } else {
            0.0
        };
        for draw in &mut draws {
            draw.lut_strength = lut_strength;
            draw.split_x = ui_output.color.split_x;
        }
        let snapshot = bw.board.snapshot_with_view_flags(
            camera,
            bw.camera.mode(),
            bw.snap_guides.clone(),
            bw.pixel_picker,
            bw.grayscale,
            bw.ui.settings.settings.show_grid_dots,
        );

        // 14. 画布 Pass + egui 叠加 Pass。
        let pixels_per_point = ui_output.pixels_per_point;
        let mut textures_delta = ui_output.textures_delta;
        let active_draws: &[ItemDrawRequest] =
            if bw.ui.status.mode == WorkspaceMode::Browse || bw.ui.sidebar.viewing_trash {
                &[]
            } else {
                &draws
            };
        let outcome = bw.renderer.render_frame(
            &snapshot,
            active_draws,
            pixels_per_point,
            Some(EguiFrame {
                primitives: &ui_output.primitives,
                textures_delta: &textures_delta,
                pixels_per_point,
            }),
        );
        textures_delta.clear();
        if let Err(err) = outcome {
            bw.status_message = Some(format!("渲染错误: {err}"));
        }

        // 15. 冒烟退出统计。
        bw.frames_rendered += 1;
        self.total_frames += 1;
        if let Some(limit) = self.smoke_frames
            && self.total_frames >= limit
        {
            let elapsed = self
                .smoke_started
                .map(|started| started.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            let stats = self.scheduler.stats();
            println!(
                "smoke: {} 帧完成，耗时 {:.2}s，平均 {:.1} FPS，后端 {}，适配器 {}，条目 {}，显存 {:.2} MB，淘汰 {} 次，抽屉请求 入队 {} / 取消 {}，状态：{}",
                self.total_frames,
                elapsed,
                self.total_frames as f32 / elapsed.max(1.0e-3),
                self.backend_name,
                self.adapter_name,
                bw.board.item_count(),
                vram_used as f64 / (1024.0 * 1024.0),
                evictions,
                stats.enqueued,
                stats.cancelled,
                bw.status_message.as_deref().unwrap_or("无")
            );
            event_loop.exit();
        }

        DeferredFrameActions {
            drawer: ui_output.drawer,
            paste,
            new_window,
            close_window: ui_output.top_bar.close_window,
            browse_thumb_requests,
            browse_add_paths,
            browse_redraw,
        }
    }
}

/// 检测指针是否命中当前未锁定选中项的 4 个缩放手柄（10px 命中半径），命中则启动等比缩放。
fn try_begin_corner_resize(bw: &BoardWindow, screen: [f32; 2]) -> Option<ItemResize> {
    let sel_id = bw.board.selected()?;
    let item = bw.board.item(sel_id)?;
    if item.locked {
        return None;
    }
    let (min, max) = bw.board.item_bounds(item);
    let a = bw.camera.world_to_screen(min);
    let b = bw.camera.world_to_screen(max);
    let left = a[0].min(b[0]);
    let right = a[0].max(b[0]);
    let top = a[1].min(b[1]);
    let bottom = a[1].max(b[1]);
    let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
    let hit_corner = corners.iter().any(|c| {
        let dx = screen[0] - c[0];
        let dy = screen[1] - c[1];
        dx * dx + dy * dy <= 10.0 * 10.0
    });
    if !hit_corner {
        return None;
    }
    let world = bw.camera.screen_to_world(screen);
    let dx = world[0] - item.position[0];
    let dy = world[1] - item.position[1];
    Some(ItemResize {
        item: sel_id,
        center_world: item.position,
        start_dist: (dx * dx + dy * dy).sqrt().max(1.0),
        start_scale: item.scale,
    })
}

/// 将选中条目包围盒、多选附加框、框选选区与 Figma 磁吸线投影到屏幕空间，供 `refcanvas-ui` 绘制矢量叠加层。
fn build_canvas_overlay(bw: &BoardWindow) -> CanvasOverlayData {
    let project_item_rect = |id: BoardItemId| -> Option<[f32; 4]> {
        let item = bw.board.item(id)?;
        let (min, max) = bw.board.item_bounds(item);
        let a = bw.camera.world_to_screen(min);
        let b = bw.camera.world_to_screen(max);
        Some([
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[0].max(b[0]),
            a[1].max(b[1]),
        ])
    };
    let primary = bw.board.selected();
    let selection_rect = primary.and_then(project_item_rect);
    let extra_selection_rects = bw
        .board
        .selected_ids()
        .into_iter()
        .filter(|id| Some(*id) != primary)
        .filter_map(project_item_rect)
        .collect();
    let marquee_rect = bw.marquee_start.and_then(|start| {
        let cur = bw.marquee_current?;
        Some([
            start[0].min(cur[0]),
            start[1].min(cur[1]),
            start[0].max(cur[0]),
            start[1].max(cur[1]),
        ])
    });
    let snap_guides = bw
        .snap_guides
        .iter()
        .map(|guide| {
            let (world_a, world_b) = match guide.axis {
                SnapGuideAxis::Vertical => {
                    ([guide.position, guide.start], [guide.position, guide.end])
                }
                SnapGuideAxis::Horizontal => {
                    ([guide.start, guide.position], [guide.end, guide.position])
                }
            };
            (
                bw.camera.world_to_screen(world_a),
                bw.camera.world_to_screen(world_b),
            )
        })
        .collect();
    CanvasOverlayData {
        selection_rect,
        extra_selection_rects,
        marquee_rect,
        selected_locked: bw.board.is_selected_locked(),
        snap_guides,
        item_count: bw.board.item_count(),
        click_through: bw.chrome.is_click_through(),
    }
}

/// 在多参考板之间无缝交换当前活跃的 `Board` 与 `Camera`。
fn switch_active_board(bw: &mut BoardWindow, target_idx: usize) {
    if target_idx == bw.active_board_idx || target_idx >= bw.saved_boards.len() {
        return;
    }
    let cur = bw.active_board_idx;
    std::mem::swap(&mut bw.board, &mut bw.saved_boards[cur].board);
    std::mem::swap(&mut bw.camera, &mut bw.saved_boards[cur].camera);
    std::mem::swap(&mut bw.board, &mut bw.saved_boards[target_idx].board);
    std::mem::swap(&mut bw.camera, &mut bw.saved_boards[target_idx].camera);
    bw.active_board_idx = target_idx;
}

/// 解码图像用于 3D LUT 拟合（统一缩放到 512px 长边，兼容 SDR 与 EXR/HDR）。
fn decode_image_for_lut(path: &std::path::Path) -> Result<refcanvas_media::DecodedImage, String> {
    decode_image_with_max_edge(path, 512)
}

/// 解码图像并缩放到指定最大边长（兼容 SDR 与 EXR/HDR）。
fn decode_image_with_max_edge(
    path: &std::path::Path,
    max_edge: u32,
) -> Result<refcanvas_media::DecodedImage, String> {
    if refcanvas_media::is_hdr_extension(path) {
        let hdr = refcanvas_media::decode_hdr_file(path).map_err(|e| e.to_string())?;
        let sdr = hdr.to_rgba8_tonemapped(0.0);
        Ok(refcanvas_media::fit_within(&sdr, max_edge))
    } else {
        refcanvas_media::decode_thumbnail(path, max_edge).map_err(|e| e.to_string())
    }
}

/// 计算 64 档归一化 `[R, G, B, Luma]` 直方图示波器曲线（320px 缩略解码 + `histogram_rgba8`）。
fn compute_scope_bins(path: &std::path::Path) -> Result<[[f32; 64]; 4], String> {
    let img = decode_image_with_max_edge(path, 320)?;
    let hist = refcanvas_color::histogram_rgba8(&img.pixels, img.width, img.height);
    let channels = [&hist.r, &hist.g, &hist.b, &hist.luma];
    let mut out = [[0.0_f32; 64]; 4];
    for (ch_idx, src) in channels.iter().enumerate() {
        let mut peak = 0_u32;
        let mut buckets = [0_u32; 64];
        for (i, slot) in buckets.iter_mut().enumerate() {
            let base = i * 4;
            let sum = src[base] + src[base + 1] + src[base + 2] + src[base + 3];
            *slot = sum;
            if sum > peak {
                peak = sum;
            }
        }
        if peak > 0 {
            let inv = 1.0 / peak as f32;
            for (dst, val) in out[ch_idx].iter_mut().zip(buckets.iter()) {
                *dst = (*val as f32 * inv).clamp(0.0, 1.0);
            }
        }
    }
    Ok(out)
}

/// 当用户切换导出精度（33³ / 65³）与当前拟合 LUT 尺寸不一致时，执行三线性重采样。
fn resample_lut_if_needed(
    lut: &refcanvas_color::LutVolume,
    target_size: u32,
) -> refcanvas_color::LutVolume {
    if lut.size() == target_size {
        return lut.clone();
    }
    let last = (target_size - 1) as f32;
    let inv = 1.0 / last;
    let mut data = Vec::with_capacity((target_size as usize).pow(3));
    for r in 0..target_size {
        for g in 0..target_size {
            for b in 0..target_size {
                data.push(lut.sample([r as f32 * inv, g as f32 * inv, b as f32 * inv]));
            }
        }
    }
    refcanvas_color::LutVolume::new(target_size, data).unwrap_or_else(|_| lut.clone())
}

/// 可靠切换无边框真全屏（Windows 上先解除最大化再进入目标显示器的 `Borderless`，确保彻底盖住任务栏）。
pub(crate) fn set_window_borderless_fullscreen(bw: &mut BoardWindow, enable: bool) {
    if enable {
        if bw.window.fullscreen().is_some() {
            bw.media_preview.set_os_fullscreen(true);
            return;
        }
        bw.was_maximized_before_fs = bw.window.is_maximized();
        if bw.was_maximized_before_fs {
            bw.window.set_maximized(false);
        }
        let monitor = bw.window.current_monitor();
        bw.window
            .set_fullscreen(Some(winit::window::Fullscreen::Borderless(monitor)));
        bw.media_preview.set_os_fullscreen(true);
        bw.window.request_redraw();
    } else {
        if bw.window.fullscreen().is_none() {
            bw.media_preview.set_os_fullscreen(false);
            bw.was_maximized_before_fs = false;
            return;
        }
        bw.window.set_fullscreen(None);
        if bw.was_maximized_before_fs {
            bw.window.set_maximized(true);
            bw.was_maximized_before_fs = false;
        }
        bw.media_preview.set_os_fullscreen(false);
        bw.window.request_redraw();
    }
}

/// 在系统文件管理器中定位并高亮指定文件。
fn reveal_path_in_explorer(path: &std::path::Path) -> Result<(), String> {
    refcanvas_win::shell::reveal_in_explorer(path)
}
