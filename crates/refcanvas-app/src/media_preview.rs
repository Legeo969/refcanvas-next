//! 多格式交互预览引擎（DX12 原生 3D MatCap 查看器 + FFmpeg 视频搓帧 + Pdfium PDF 翻页 + 截屏入板）。
//!
//! 全部复用现有 `wgpu::Device`/`Queue` 与 `refcanvas-media` 解析器，零额外第三方依赖。

use std::path::{Path, PathBuf};

use refcanvas_core::{AssetId, AssetKind};
use refcanvas_media::{
    DecodedImage, MediaPlayer, PlayerEvent, decode_bytes, encode_png, is_mesh_path, load_mesh,
    pdf_page_count, render_pdf_page, thumbnail_png,
};
use refcanvas_render::viewer_3d::{MatCapParams, MeshInput, MeshInputVertex, Viewer3D};
use refcanvas_ui::InspectorPreview;

/// 交互式 3D 视口离屏渲染分辨率。
const VIEWPORT_3D_WIDTH: u32 = 640;
const VIEWPORT_3D_HEIGHT: u32 = 480;
/// 全屏沉浸式 3D 视口离屏渲染分辨率。
const VIEWPORT_3D_FS_WIDTH: u32 = 1280;
const VIEWPORT_3D_FS_HEIGHT: u32 = 960;
/// 画廊卡片 3D 缩略图边长。
const THUMB_3D_EDGE: u32 = 256;
/// 视频 / PDF 预览渲染最长边（普通检查器）。
const PREVIEW_MEDIA_EDGE: u32 = 512;
/// PDF 全屏预览渲染最长边。
const PREVIEW_PDF_FS_EDGE: u32 = 1440;
/// 视频实时解码最大边长（普通检查器 / 全屏）。
const VIDEO_MAX_EDGE: u32 = 960;
const VIDEO_MAX_EDGE_FS: u32 = 1920;
/// 全屏原图/EXR 异步高清解码最大边长（防止超大图爆显存）。
const HIGH_RES_MAX_EDGE: u32 = 2560;

/// 后台高清原图解码结果通道载荷：`(代际号, 解码结果)`。
type HighResDecodeResult = (u64, Result<DecodedImage, String>);

/// 单窗口的多格式交互预览控制器。
pub struct MediaPreviewController {
    viewer_3d: Viewer3D,
    active_asset: Option<AssetId>,
    active_kind: Option<AssetKind>,
    active_path: Option<PathBuf>,
    preview_handle: Option<egui::TextureHandle>,
    last_rgba: Option<DecodedImage>,
    info_line: Option<String>,
    status_hint: Option<String>,
    video_frame: u32,
    video_total_frames: u32,
    pdf_page: u32,
    pdf_total_pages: u32,
    matcap_preset: u8,
    player: MediaPlayer,
    media_loading: bool,
    media_playing: bool,
    media_position_secs: f64,
    media_duration_secs: f64,
    media_volume: f32,
    media_muted: bool,
    fullscreen_active: bool,
    media_speed: f32,
    media_loop: bool,
    audio_levels: [f32; 24],
    high_res_handle: Option<egui::TextureHandle>,
    high_res_tx: crossbeam_channel::Sender<HighResDecodeResult>,
    high_res_rx: crossbeam_channel::Receiver<HighResDecodeResult>,
    high_res_gen: u64,
    high_res_loading: bool,
    natural_ended_audio: bool,
    os_fullscreen: bool,
    audio_track_index: Option<(usize, usize)>,
}

impl MediaPreviewController {
    /// 复用主窗口共享的 `wgpu::Device` 和 `Queue` 初始化 3D 渲染管线。
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let (high_res_tx, high_res_rx) = crossbeam_channel::unbounded();
        Self {
            viewer_3d: Viewer3D::new(device, queue),
            active_asset: None,
            active_kind: None,
            active_path: None,
            preview_handle: None,
            last_rgba: None,
            info_line: None,
            status_hint: None,
            video_frame: 0,
            video_total_frames: 0,
            pdf_page: 0,
            pdf_total_pages: 0,
            matcap_preset: 0,
            player: MediaPlayer::new(),
            media_loading: false,
            media_playing: false,
            media_position_secs: 0.0,
            media_duration_secs: 0.0,
            media_volume: 0.85,
            media_muted: false,
            fullscreen_active: false,
            media_speed: 1.0,
            media_loop: false,
            audio_levels: [0.0; 24],
            high_res_handle: None,
            high_res_tx,
            high_res_rx,
            high_res_gen: 0,
            high_res_loading: false,
            natural_ended_audio: false,
            os_fullscreen: false,
            audio_track_index: None,
        }
    }

    /// 当前预览控制器选中的资产 ID。
    pub fn active_asset(&self) -> Option<AssetId> {
        self.active_asset
    }

    /// 为画廊中的 3D 模型卡片生成一张 256×256 DX12 MatCap 缩略图。
    pub fn render_3d_thumbnail(
        &mut self,
        asset_id: AssetId,
        path: &Path,
        ctx: &egui::Context,
    ) -> Option<egui::TextureHandle> {
        if !is_mesh_path(path) {
            return None;
        }
        if !self.viewer_3d.has_mesh(asset_id.0) {
            let mesh_data = load_mesh(path).ok()?;
            let input = mesh_data_to_input(&mesh_data);
            self.viewer_3d.upload_mesh(asset_id.0, &input).ok()?;
        }
        let prev_cam = self.viewer_3d.camera;
        let prev_params = self.viewer_3d.params;
        let prev_grid = self.viewer_3d.show_grid;
        let prev_wire = self.viewer_3d.wireframe;
        self.apply_camera_preset_raw(0);
        self.viewer_3d.params = matcap_for_preset(0);
        self.viewer_3d.show_grid = false;
        self.viewer_3d.wireframe = false;
        let rendered = self
            .viewer_3d
            .render_offscreen(asset_id.0, THUMB_3D_EDGE)
            .ok();
        self.viewer_3d.camera = prev_cam;
        self.viewer_3d.params = prev_params;
        self.viewer_3d.show_grid = prev_grid;
        self.viewer_3d.wireframe = prev_wire;

        let view = rendered?;
        let color_img = egui::ColorImage::from_rgba_unmultiplied(
            [view.width as usize, view.height as usize],
            &view.pixels,
        );
        Some(ctx.load_texture(
            format!("thumb-3d-{}", asset_id.0),
            color_img,
            egui::TextureOptions::LINEAR,
        ))
    }

    /// 选中新的素材条目时初始化对应的交互预览（3D / 视频 / 音频 / PDF / 高清图）。
    pub fn select_asset(
        &mut self,
        asset_id: AssetId,
        kind: AssetKind,
        path: PathBuf,
        ctx: &egui::Context,
    ) {
        self.select_asset_with_autoplay(asset_id, kind, path, false, ctx);
    }

    /// 选中新的素材条目并指定音视频是否立即自动播放。
    pub fn select_asset_with_autoplay(
        &mut self,
        asset_id: AssetId,
        kind: AssetKind,
        path: PathBuf,
        autoplay: bool,
        ctx: &egui::Context,
    ) {
        self.player.stop();
        self.media_loading = false;
        self.media_playing = false;
        self.media_position_secs = 0.0;
        self.media_duration_secs = 0.0;
        self.audio_levels = [0.0; 24];
        self.high_res_handle = None;
        self.high_res_gen = self.high_res_gen.wrapping_add(1);
        self.high_res_loading = false;
        self.natural_ended_audio = false;
        self.active_asset = Some(asset_id);
        self.active_kind = Some(kind);
        self.active_path = Some(path.clone());
        self.preview_handle = None;
        self.last_rgba = None;
        self.info_line = None;
        self.status_hint = None;

        self.sync_player_settings();

        match kind {
            AssetKind::Model3D => {
                if !is_mesh_path(&path) {
                    self.status_hint =
                        Some("当前原生 3D 视口支持 OBJ / GLB / GLTF / STL / FBX 格式".to_string());
                    return;
                }
                match load_mesh(&path) {
                    Ok(mesh_data) => {
                        let v_count = mesh_data.vertex_count();
                        let t_count = mesh_data.triangle_count();
                        let input = mesh_data_to_input(&mesh_data);
                        if let Err(err) = self.viewer_3d.upload_mesh(asset_id.0, &input) {
                            self.status_hint = Some(format!("上传 3D 网格失败: {err}"));
                            return;
                        }
                        self.info_line = Some(format!("{v_count} 顶点 · {t_count} 三角面"));
                        self.apply_camera_preset_raw(0);
                        self.viewer_3d.params = matcap_for_preset(self.matcap_preset);
                        self.rerender_3d(ctx);
                    }
                    Err(err) => {
                        self.status_hint = Some(format!("3D 解析失败: {err}"));
                    }
                }
            }
            AssetKind::Video => {
                self.video_frame = 0;
                self.video_total_frames = 120;
                self.media_loading = true;
                self.status_hint = Some("正在加载视频首帧...".to_string());
                self.player.open_video(&path, autoplay);
            }
            AssetKind::Audio => {
                self.media_loading = true;
                self.status_hint = Some("正在加载音频...".to_string());
                self.player.open_audio(&path, autoplay);
            }
            AssetKind::Pdf => {
                self.pdf_page = 0;
                self.pdf_total_pages = pdf_page_count(&path).unwrap_or(1).max(1);
                self.seek_pdf(0, ctx);
            }
            AssetKind::Image | AssetKind::ExrHdr if self.fullscreen_active => {
                self.spawn_high_res_decode(path, kind);
            }
            _ => {}
        }
    }

    /// 切换沉浸式全屏预览态：动态提升视频/3D/PDF 分辨率并按需异步解码高清原图。
    pub fn set_fullscreen(&mut self, active: bool, ctx: &egui::Context) {
        if self.fullscreen_active == active {
            return;
        }
        self.fullscreen_active = active;
        match self.active_kind {
            Some(AssetKind::Video) => {
                self.player.set_video_max_edge(if active {
                    VIDEO_MAX_EDGE_FS
                } else {
                    VIDEO_MAX_EDGE
                });
            }
            Some(AssetKind::Model3D) => {
                self.rerender_3d(ctx);
            }
            Some(AssetKind::Pdf) => {
                self.seek_pdf(self.pdf_page, ctx);
            }
            Some(AssetKind::Image | AssetKind::ExrHdr) => {
                if active {
                    if self.high_res_handle.is_none()
                        && !self.high_res_loading
                        && let (Some(kind), Some(path)) =
                            (self.active_kind, self.active_path.clone())
                    {
                        self.spawn_high_res_decode(path, kind);
                    }
                } else {
                    self.high_res_handle = None;
                    self.high_res_gen = self.high_res_gen.wrapping_add(1);
                    self.high_res_loading = false;
                }
            }
            _ => {
                if !active {
                    self.high_res_handle = None;
                    self.high_res_gen = self.high_res_gen.wrapping_add(1);
                    self.high_res_loading = false;
                }
            }
        }
    }

    /// 3D 视口旋转。
    pub fn orbit_3d(&mut self, delta: [f32; 2], ctx: &egui::Context) {
        if self.active_kind != Some(AssetKind::Model3D) {
            return;
        }
        self.viewer_3d
            .camera
            .orbit(-delta[0] * 0.012, delta[1] * 0.012);
        self.rerender_3d(ctx);
    }

    /// 3D 视口缩放。
    pub fn zoom_3d(&mut self, factor: f32, ctx: &egui::Context) {
        if self.active_kind != Some(AssetKind::Model3D) || (factor - 1.0).abs() < 1.0e-4 {
            return;
        }
        self.viewer_3d.camera.zoom(factor);
        self.rerender_3d(ctx);
    }

    /// 切换 3D 相机预设机位（0=默认, 1=顶视, 2=前视, 3=左视, 4=右视）。
    pub fn set_camera_preset_3d(&mut self, preset: u8, ctx: &egui::Context) {
        if self.active_kind != Some(AssetKind::Model3D) {
            return;
        }
        self.apply_camera_preset_raw(preset);
        self.rerender_3d(ctx);
    }

    /// 切换 3D MatCap 材质球预设。
    pub fn set_matcap_preset_3d(&mut self, preset: u8, ctx: &egui::Context) {
        self.matcap_preset = preset;
        if self.active_kind != Some(AssetKind::Model3D) {
            return;
        }
        self.viewer_3d.params = matcap_for_preset(preset);
        self.rerender_3d(ctx);
    }

    /// 切换 3D 地面参考网格与 RGB 坐标轴。
    pub fn toggle_grid_3d(&mut self, ctx: &egui::Context) {
        self.viewer_3d.show_grid = !self.viewer_3d.show_grid;
        if self.active_kind == Some(AssetKind::Model3D) {
            self.rerender_3d(ctx);
        }
    }

    /// 切换 3D 模型线框叠加。
    pub fn toggle_wireframe_3d(&mut self, ctx: &egui::Context) {
        self.viewer_3d.wireframe = !self.viewer_3d.wireframe;
        if self.active_kind == Some(AssetKind::Model3D) {
            self.rerender_3d(ctx);
        }
    }

    /// 视频跳转到指定帧。
    pub fn seek_video(&mut self, frame: u32, ctx: &egui::Context) {
        let Some(path) = self.active_path.clone() else {
            return;
        };
        self.video_frame = frame;
        match thumbnail_png(&path, frame, PREVIEW_MEDIA_EDGE, 4_000)
            .or_else(|_| thumbnail_png(&path, 0, PREVIEW_MEDIA_EDGE, 4_000))
        {
            Ok(png_bytes) => match decode_bytes(&png_bytes) {
                Ok(decoded) => {
                    self.status_hint = None;
                    self.set_preview_image(decoded, ctx);
                }
                Err(err) => {
                    self.status_hint = Some(format!("解码视频帧失败: {err}"));
                }
            },
            Err(err) => {
                self.status_hint = Some(format!("需要系统 PATH 中包含 ffmpeg ({err})"));
            }
        }
    }

    /// PDF 跳转到指定页码（0 起）。
    pub fn seek_pdf(&mut self, page: u32, ctx: &egui::Context) {
        let Some(path) = self.active_path.clone() else {
            return;
        };
        let max_edge = if self.fullscreen_active {
            PREVIEW_PDF_FS_EDGE
        } else {
            PREVIEW_MEDIA_EDGE
        };
        match render_pdf_page(&path, page, max_edge) {
            Ok(rendered) => {
                self.pdf_page = rendered.page_index;
                self.pdf_total_pages = rendered.page_count.max(1);
                self.info_line = Some(format!(
                    "第 {} / {} 页",
                    self.pdf_page + 1,
                    self.pdf_total_pages
                ));
                self.status_hint = None;
                self.set_preview_image(rendered.image, ctx);
            }
            Err(err) => {
                self.status_hint = Some(format!("PDF 渲染需 pdfium.dll ({err})"));
            }
        }
    }

    /// 将当前 3D 视角 / 视频帧 / PDF 页编码为 PNG 缓存文件，返回文件路径供直接加入参考板。
    pub fn capture_to_png_file(&self) -> Result<PathBuf, String> {
        let img = self
            .last_rgba
            .as_ref()
            .ok_or_else(|| "当前没有可截取的预览画面".to_string())?;
        let png = encode_png(img).map_err(|e| format!("编码 PNG 失败: {e}"))?;
        let dir = crate::library::default_cache_dir().join("captures");
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建截图缓存目录失败: {e}"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let stem = self
            .active_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("capture");
        let out = dir.join(format!("{stem}-{stamp}.png"));
        std::fs::write(&out, png).map_err(|e| format!("写入截图失败: {e}"))?;
        Ok(out)
    }

    /// 轮询后台音视频播放线程事件并刷新当前视频帧纹理。
    pub fn poll_playback(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        let mut latest_frame: Option<DecodedImage> = None;
        while let Some(evt) = self.player.try_recv() {
            changed = true;
            match evt {
                PlayerEvent::Loaded {
                    duration_secs,
                    info_line,
                    is_audio_only,
                    ..
                } => {
                    self.media_duration_secs = duration_secs;
                    self.info_line = Some(info_line);
                    self.status_hint = None;
                    if is_audio_only {
                        self.media_loading = false;
                    }
                }
                PlayerEvent::Frame(img) => {
                    self.media_loading = false;
                    latest_frame = Some(img);
                }
                PlayerEvent::Progress {
                    position_secs,
                    duration_secs,
                    is_playing,
                    seek_epoch,
                } => {
                    if seek_epoch < self.player.current_seek_epoch() {
                        continue;
                    }
                    self.media_position_secs = position_secs;
                    if duration_secs > 0.0 {
                        self.media_duration_secs = duration_secs;
                    }
                    self.media_playing = is_playing;
                }
                PlayerEvent::AudioLevels(levels) => {
                    self.audio_levels = levels;
                }
                PlayerEvent::Ended => {
                    self.media_playing = false;
                    self.audio_levels = [0.0; 24];
                    if self.active_kind == Some(AssetKind::Audio) && !self.media_loop {
                        self.natural_ended_audio = true;
                    }
                }
                PlayerEvent::Error(msg) => {
                    self.media_loading = false;
                    self.media_playing = false;
                    self.audio_levels = [0.0; 24];
                    self.status_hint = Some(msg);
                }
            }
        }
        while let Ok((generation, result)) = self.high_res_rx.try_recv() {
            if generation != self.high_res_gen {
                continue;
            }
            changed = true;
            self.high_res_loading = false;
            match result {
                Ok(img) => {
                    let expected = (img.width as usize)
                        .saturating_mul(img.height as usize)
                        .saturating_mul(4);
                    if img.width > 0 && img.height > 0 && img.pixels.len() == expected {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                            [img.width as usize, img.height as usize],
                            &img.pixels,
                        );
                        let handle = ctx.load_texture(
                            "refcanvas-fullscreen-highres",
                            color_img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.high_res_handle = Some(handle);
                    }
                }
                Err(err) => {
                    self.status_hint = Some(format!("高清预览加载失败: {err}"));
                }
            }
        }
        if let Some(frame) = latest_frame {
            self.status_hint = None;
            self.set_preview_image(frame, ctx);
        }
        changed || self.media_playing || self.high_res_loading
    }

    /// 当前是否有音视频或高清原图处于加载或播放中（用于驱动主循环持续刷新）。
    pub fn is_media_playing(&self) -> bool {
        self.media_playing || self.media_loading || self.high_res_loading
    }

    /// 取出并清除音频自然播完标志（用于触发自动连播下一首）。
    pub fn take_audio_ended(&mut self) -> bool {
        std::mem::take(&mut self.natural_ended_audio)
    }

    /// 更新当前选中音频在目录歌单中的 1-based 序号与总数。
    pub fn set_audio_track_index(&mut self, idx: Option<(usize, usize)>) {
        self.audio_track_index = idx;
    }

    /// 同步系统无边框真全屏状态。
    pub fn set_os_fullscreen(&mut self, on: bool) {
        self.os_fullscreen = on;
    }

    /// 切换音视频播放 / 暂停。
    pub fn toggle_media_play(&mut self) {
        if matches!(self.active_kind, Some(AssetKind::Video | AssetKind::Audio)) {
            self.player.toggle_play();
        }
    }

    /// 音视频跳转到指定秒数。
    pub fn seek_media(&mut self, secs: f64) {
        if matches!(self.active_kind, Some(AssetKind::Video | AssetKind::Audio)) {
            self.media_position_secs = secs.max(0.0);
            self.player.seek(secs);
        }
    }

    /// 音视频相对当前位置快进 / 快退指定秒数。
    pub fn seek_media_relative(&mut self, delta: f64) {
        if matches!(self.active_kind, Some(AssetKind::Video | AssetKind::Audio))
            && delta.is_finite()
        {
            let mut target = (self.media_position_secs + delta).max(0.0);
            if self.media_duration_secs > 0.0 {
                target = target.min(self.media_duration_secs);
            }
            self.media_position_secs = target;
            self.player.seek_relative(delta);
        }
    }

    /// 设置音视频播放倍速（夹紧到 `0.25..=4.0`）。
    pub fn set_media_speed(&mut self, speed: f32) {
        if !speed.is_finite() {
            return;
        }
        let clamped = speed.clamp(0.25, 4.0);
        self.media_speed = clamped;
        self.player.set_speed(clamped);
    }

    /// 切换音视频单曲循环状态。
    pub fn toggle_media_loop(&mut self) {
        self.media_loop = !self.media_loop;
        self.player.set_loop(self.media_loop);
    }

    /// 调整音视频音量（0.0..=1.0）。
    pub fn set_media_volume(&mut self, volume: f32) {
        let clamped = volume.clamp(0.0, 1.0);
        self.media_volume = clamped;
        if clamped > 0.001 {
            self.media_muted = false;
        }
        self.player.set_volume(if self.media_muted {
            0.0
        } else {
            self.media_volume
        });
    }

    /// 切换音视频静音状态。
    pub fn toggle_media_mute(&mut self) {
        self.media_muted = !self.media_muted;
        self.player.set_volume(if self.media_muted {
            0.0
        } else {
            self.media_volume
        });
    }

    /// 停止当前音视频播放。
    pub fn stop_media(&mut self) {
        self.player.stop();
        self.media_loading = false;
        self.media_playing = false;
        self.audio_levels = [0.0; 24];
        self.natural_ended_audio = false;
    }

    /// 投影当前状态到 `InspectorPreview`。
    pub fn project(&self) -> InspectorPreview {
        InspectorPreview {
            texture: self.preview_handle.as_ref().map(|h| h.id()),
            texture_size: self.preview_handle.as_ref().map(|h| {
                let s = h.resolution();
                [s[0] as f32, s[1] as f32]
            }),
            info_line: self.info_line.clone(),
            status_hint: self.status_hint.clone(),
            video_frame: self.video_frame,
            video_total_frames: self.video_total_frames,
            pdf_page: self.pdf_page,
            pdf_total_pages: self.pdf_total_pages,
            matcap_preset: self.matcap_preset,
            show_grid_3d: self.viewer_3d.show_grid,
            wireframe_3d: self.viewer_3d.wireframe,
            media_playing: self.media_playing,
            media_position_secs: self.media_position_secs,
            media_duration_secs: self.media_duration_secs,
            media_volume: self.media_volume,
            media_muted: self.media_muted,
            media_speed: self.media_speed,
            media_loop: self.media_loop,
            audio_levels: self.audio_levels,
            audio_track_index: self.audio_track_index,
            high_res_texture: self.high_res_handle.as_ref().map(|h| h.id()),
            high_res_size: self.high_res_handle.as_ref().map(|h| {
                let s = h.resolution();
                [s[0] as f32, s[1] as f32]
            }),
            os_fullscreen: self.os_fullscreen,
        }
    }

    fn sync_player_settings(&self) {
        self.player.set_volume(if self.media_muted {
            0.0
        } else {
            self.media_volume
        });
        self.player.set_speed(self.media_speed);
        self.player.set_loop(self.media_loop);
        self.player.set_video_max_edge(if self.fullscreen_active {
            VIDEO_MAX_EDGE_FS
        } else {
            VIDEO_MAX_EDGE
        });
    }

    fn spawn_high_res_decode(&mut self, path: PathBuf, kind: AssetKind) {
        self.high_res_gen = self.high_res_gen.wrapping_add(1);
        let generation = self.high_res_gen;
        self.high_res_handle = None;
        self.high_res_loading = true;
        let tx = self.high_res_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("refcanvas-highres-decode".to_string())
            .spawn(move || {
                let result =
                    if kind == AssetKind::ExrHdr || refcanvas_media::is_hdr_extension(&path) {
                        refcanvas_media::decode_hdr_file(&path)
                            .map(|hdr| {
                                let sdr = hdr.to_rgba8_tonemapped(0.0);
                                refcanvas_media::fit_within(&sdr, HIGH_RES_MAX_EDGE)
                            })
                            .map_err(|err| err.to_string())
                    } else {
                        refcanvas_media::decode_file(&path)
                            .map(|img| refcanvas_media::fit_within(&img, HIGH_RES_MAX_EDGE))
                            .map_err(|err| err.to_string())
                    };
                let _ = tx.send((generation, result));
            });
        if spawned.is_err() {
            self.high_res_loading = false;
        }
    }

    fn rerender_3d(&mut self, ctx: &egui::Context) {
        let Some(asset_id) = self.active_asset else {
            return;
        };
        let (width, height) = if self.fullscreen_active {
            (VIEWPORT_3D_FS_WIDTH, VIEWPORT_3D_FS_HEIGHT)
        } else {
            (VIEWPORT_3D_WIDTH, VIEWPORT_3D_HEIGHT)
        };
        match self
            .viewer_3d
            .render_offscreen_sized(asset_id.0, width, height)
        {
            Ok(view) => {
                self.status_hint = None;
                self.set_preview_image(
                    DecodedImage {
                        width: view.width,
                        height: view.height,
                        pixels: view.pixels,
                    },
                    ctx,
                );
            }
            Err(err) => {
                self.status_hint = Some(format!("3D 渲染失败: {err}"));
            }
        }
    }

    fn set_preview_image(&mut self, img: DecodedImage, ctx: &egui::Context) {
        let expected = (img.width as usize)
            .saturating_mul(img.height as usize)
            .saturating_mul(4);
        if img.width == 0 || img.height == 0 || img.pixels.len() != expected {
            return;
        }
        let color_img = egui::ColorImage::from_rgba_unmultiplied(
            [img.width as usize, img.height as usize],
            &img.pixels,
        );
        let handle = ctx.load_texture(
            "refcanvas-inspector-live-preview",
            color_img,
            egui::TextureOptions::LINEAR,
        );
        self.preview_handle = Some(handle);
        self.last_rgba = Some(img);
    }

    fn apply_camera_preset_raw(&mut self, preset: u8) {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
        self.viewer_3d.camera.distance = 2.6;
        match preset {
            1 => {
                // 顶视
                self.viewer_3d.camera.yaw = 0.0;
                self.viewer_3d.camera.pitch = 1.48;
            }
            2 => {
                // 前视
                self.viewer_3d.camera.yaw = 0.0;
                self.viewer_3d.camera.pitch = 0.05;
            }
            3 => {
                // 左视
                self.viewer_3d.camera.yaw = -FRAC_PI_2;
                self.viewer_3d.camera.pitch = 0.05;
            }
            4 => {
                // 右视
                self.viewer_3d.camera.yaw = FRAC_PI_2;
                self.viewer_3d.camera.pitch = 0.05;
            }
            _ => {
                // 默认 3/4 视角
                self.viewer_3d.camera.yaw = FRAC_PI_4;
                self.viewer_3d.camera.pitch = 0.35;
            }
        }
    }
}

fn mesh_data_to_input(data: &refcanvas_media::MeshData) -> MeshInput {
    let vertices: Vec<MeshInputVertex> = data
        .vertices
        .iter()
        .map(|v| MeshInputVertex {
            position: v.position,
            normal: v.normal,
            uv: v.uv,
        })
        .collect();
    let min = data.bounds.min;
    let max = data.bounds.max;
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let dx = (max[0] - min[0]) * 0.5;
    let dy = (max[1] - min[1]) * 0.5;
    let dz = (max[2] - min[2]) * 0.5;
    let radius = (dx * dx + dy * dy + dz * dz).sqrt().max(1.0e-4);
    MeshInput::normalized(vertices, &data.indices, center, radius)
}

fn matcap_for_preset(preset: u8) -> MatCapParams {
    match preset {
        1 => MatCapParams {
            base_color: [0.82, 0.85, 0.90],
            specular: 0.95,
            ambient: 0.18,
            metallic: 0.85,
        },
        2 => MatCapParams {
            base_color: [0.84, 0.56, 0.42],
            specular: 0.45,
            ambient: 0.25,
            metallic: 0.08,
        },
        _ => MatCapParams::default(),
    }
}
