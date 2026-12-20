//! 后台事件消费与资产抽屉 / 纹理请求的应用层桥接。
//!
//! M2 逻辑原样保留，M4 起改为按窗口路由：解码完成的白板纹理会回到发起请求的那个窗口，
//! 抽屉缩略图与搓帧预览则广播到全部窗口（每个窗口各持一份 `egui` 纹理）。

use std::sync::Arc;

use refcanvas_core::{AssetId, BackendCommand, BackendEvent};
use refcanvas_media::DecodedImage;
use refcanvas_media::cache::RequestKind;
use refcanvas_render::TextureKey;
use refcanvas_render::lod::tile_source_rect;
use refcanvas_render::scene::build_desired_textures;
use refcanvas_ui::{DrawerAction, DrawerAsset, DrawerOutput};
use winit::window::WindowId;

use crate::{
    App, BoardWindow, DRAWER_THUMB_EDGE, MAX_SUBMISSIONS_PER_FRAME, PendingTarget,
    SCRUB_ASSET_ID_BASE, asset_of_key,
};

impl App {
    /// 处理一条后台事件：解码完成则上传纹理 / 回填缩略图，错误则记录到状态栏。
    pub fn handle_backend_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::DecodedImageReady {
                req_id,
                asset_id,
                width,
                height,
                is_hdr,
                pixels,
                ..
            } => {
                let Some(target) = self.pending.remove(&req_id) else {
                    return;
                };
                match target {
                    PendingTarget::Board { window, key } => {
                        let Some(bw) = self.windows.get_mut(&window) else {
                            return;
                        };
                        bw.in_flight.remove(&key);
                        let upload_res = if is_hdr {
                            bw.renderer
                                .renderer_mut()
                                .upload_rgba16f(key, width, height, &pixels, asset_id)
                        } else {
                            // 缓存最新 SDR 像素以支撑按住 `S` 吸色放大镜采样。
                            if matches!(key, TextureKey::Full { .. }) || bw.pixel_cache.is_none() {
                                bw.pixel_cache = Some(crate::PixelCache {
                                    asset: asset_id,
                                    width,
                                    height,
                                    pixels: Arc::clone(&pixels),
                                });
                            }
                            bw.renderer
                                .renderer_mut()
                                .upload_rgba8(key, width, height, &pixels, asset_id)
                        };
                        if let Err(err) = upload_res {
                            bw.status_message = Some(format!("纹理上传失败: {err}"));
                        }
                        bw.window.request_redraw();
                    }
                    PendingTarget::Drawer(asset) => {
                        let expected_rgba8 = (width as usize)
                            .saturating_mul(height as usize)
                            .saturating_mul(4);
                        if width == 0 || height == 0 {
                            return;
                        }
                        let rgba8 = if !is_hdr && pixels.len() == expected_rgba8 {
                            pixels.to_vec()
                        } else if is_hdr && pixels.len() == expected_rgba8.saturating_mul(2) {
                            // 将 HDR RGBA16F 缩略图安全色调映射为 sRGB RGBA8，杜绝 egui::ColorImage 断言崩溃。
                            rgba16f_to_srgb_rgba8(&pixels)
                        } else {
                            return;
                        };
                        let decoded = DecodedImage {
                            width,
                            height,
                            pixels: rgba8,
                        };
                        self.store_drawer_thumbnail(asset, &decoded);
                    }
                    PendingTarget::Scrub { asset_id, frame } => {
                        self.store_scrub_preview(asset_id, frame, width, height, &pixels);
                    }
                }
            }
            BackendEvent::ScanProgress { scanned, indexed } => {
                self.set_status(format!("扫描中：{scanned} 个条目，已索引 {indexed}"));
            }
            BackendEvent::DirectoryUpdated { root } => {
                if let Some(library) = self.library.as_mut() {
                    let result = library.reload();
                    match result {
                        Ok(()) => {
                            self.library_revision = self.library_revision.wrapping_add(1);
                            let count = library.assets().len();
                            self.set_status(format!("已索引 {count} 条资产（{}）", root.display()));
                            for bw in self.windows.values_mut() {
                                bw.ui.drawer.reset_requests();
                            }
                            self.scheduler.retain_viewport(&[]);
                        }
                        Err(err) => {
                            self.set_status(format!("刷新索引失败: {err}"));
                        }
                    }
                }
            }
            BackendEvent::ColorMatchReady {
                lut_size, lut_rgb, ..
            } => match refcanvas_color::LutVolume::new(lut_size, lut_rgb.to_vec()) {
                Ok(volume) => {
                    for bw in self.windows.values_mut() {
                        bw.renderer.renderer_mut().upload_lut(&volume);
                        bw.ui.color.lut_ready = true;
                        bw.ui.color.status = Some(format!("已应用 {lut_size}³ 仿色 3D LUT"));
                        bw.window.request_redraw();
                    }
                    self.set_status(format!("仿色拟合完成（{lut_size}³ LUT 已上传 GPU）"));
                }
                Err(err) => {
                    self.set_status(format!("上传仿色 LUT 失败: {err}"));
                }
            },
            BackendEvent::DisplayHdrChanged {
                sdr_white_level_multiplier,
                ..
            } => {
                for bw in self.windows.values_mut() {
                    bw.renderer.set_sdr_white_level(sdr_white_level_multiplier);
                    bw.ui.color.hdr_output = bw.renderer.is_hdr();
                    bw.ui.color.sdr_white_level = bw.renderer.hdr_config().sdr_white_level;
                    bw.window.request_redraw();
                }
            }
            BackendEvent::BackendError { context, message } => {
                self.set_status(format!("后台错误 {context}: {message}"));
            }
        }
    }

    /// 把抽屉缩略图转成 egui 纹理（每个窗口各持一份），并写入磁盘缓存。
    pub fn store_drawer_thumbnail(&mut self, asset: AssetId, decoded: &DecodedImage) {
        let expected = (decoded.width as usize)
            .saturating_mul(decoded.height as usize)
            .saturating_mul(4);
        if decoded.width == 0 || decoded.height == 0 || decoded.pixels.len() != expected {
            return;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [decoded.width as usize, decoded.height as usize],
            &decoded.pixels,
        );
        for bw in self.windows.values_mut() {
            let handle = bw.ui.context().load_texture(
                format!("drawer-thumb-{asset}"),
                image.clone(),
                egui::TextureOptions::LINEAR,
            );
            let texture_id = handle.id();
            bw.thumbnails.insert(asset, handle);
            set_card_thumbnail(bw, asset, texture_id);
        }
        // 回写磁盘缓存：二次打开同目录直接命中，不再重复解码原图。
        if let Some(library) = self.library.as_ref()
            && let Some(record) = library.asset(asset)
            && let Some(key) = library.cache_key(record, DRAWER_THUMB_EDGE)
            && let Err(err) = library.cache().put(&key, decoded)
        {
            self.set_status(format!("写入缩略图缓存失败: {err}"));
        }
    }

    /// 把搓帧预览转成 egui 纹理并回填到序列卡片。
    pub fn store_scrub_preview(
        &mut self,
        asset_id: AssetId,
        frame: u32,
        width: u32,
        height: u32,
        pixels: &Arc<[u8]>,
    ) {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if width == 0 || height == 0 || pixels.len() != expected {
            return;
        }
        let image =
            egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], pixels);
        for bw in self.windows.values_mut() {
            let handle = bw.ui.context().load_texture(
                format!("scrub-{}-{frame}", asset_id.0),
                image.clone(),
                egui::TextureOptions::LINEAR,
            );
            let texture_id = handle.id();
            bw.scrub_textures.insert((asset_id, frame), handle);
            bw.scrub_preview.insert((asset_id, frame), texture_id);
            bw.scrub_current = Some((asset_id, frame));
            set_card_thumbnail(bw, asset_id, texture_id);
        }
    }

    /// 应用某个窗口的抽屉动作：缩略图请求、搓帧、拖拽入画布、选中。
    pub fn apply_drawer_actions(&mut self, window_id: WindowId, drawer: &DrawerOutput) {
        for action in &drawer.actions {
            match action {
                DrawerAction::RequestThumbnail {
                    asset_id,
                    target_edge,
                } => {
                    // 命中磁盘缓存则直接解码缓存，不再请求原图。
                    if let Some(library) = self.library.as_ref()
                        && let Some(record) = library.asset(*asset_id)
                        && let Some(key) = library.cache_key(record, *target_edge)
                        && let Ok(Some(decoded)) = library.cache().get(&key)
                    {
                        self.store_drawer_thumbnail(*asset_id, &decoded);
                        continue;
                    }
                    let req_id = self.next_req_id();
                    self.scheduler
                        .enqueue(req_id, *asset_id, RequestKind::Thumbnail, 0);
                }
                DrawerAction::ScrubFrame { asset_id, frame } => {
                    self.request_scrub_frame(window_id, *asset_id, *frame);
                }
                DrawerAction::DropAssetToCanvas { asset_id, screen } => {
                    self.drop_asset_to_canvas(window_id, *asset_id, Some(*screen));
                }
                DrawerAction::SelectAsset { asset_id } => {
                    if let Some(bw) = self.windows.get_mut(&window_id) {
                        bw.drawer_selected = Some(*asset_id);
                    }
                }
                DrawerAction::Toggled { open } => {
                    self.set_status(if *open {
                        "资产抽屉已展开".to_string()
                    } else {
                        "资产抽屉已收起".to_string()
                    });
                }
            }
        }
    }

    /// 序列搓帧：命中已解码的预览纹理则直接回填，否则向解码池请求该帧缩略图。
    fn request_scrub_frame(&mut self, window_id: WindowId, asset_id: AssetId, frame: u32) {
        let cached = self
            .windows
            .get(&window_id)
            .and_then(|bw| bw.scrub_preview.get(&(asset_id, frame)).copied());
        if let Some(texture_id) = cached {
            if let Some(bw) = self.windows.get_mut(&window_id) {
                bw.scrub_current = Some((asset_id, frame));
                set_card_thumbnail(bw, asset_id, texture_id);
            }
            return;
        }
        let Some(path) = self
            .library
            .as_ref()
            .and_then(|library| library.frame_path(asset_id, frame))
            .map(|path| path.to_path_buf())
        else {
            return;
        };
        let preview_asset = AssetId(SCRUB_ASSET_ID_BASE + asset_id.0);
        self.paths.insert(preview_asset, path);
        let req_id = self.next_req_id();
        if self.submit(
            BackendCommand::RequestThumbnail {
                req_id,
                asset_id: preview_asset,
                target_edge: 512,
            },
            req_id,
            PendingTarget::Scrub { asset_id, frame },
        ) && let Some(bw) = self.windows.get_mut(&window_id)
        {
            bw.scrub_current = Some((asset_id, frame));
        }
    }

    /// 状态栏的抽屉提示：库资产数 + 当前搓帧预览。
    pub fn drawer_hint(&self, window_id: WindowId) -> Option<String> {
        let library = self.library.as_ref()?;
        let total = library.assets().len();
        let sequences = library
            .assets()
            .iter()
            .filter(|asset| asset.is_sequence())
            .count();
        let bytes: u64 = library.assets().iter().map(|asset| asset.byte_size).sum();
        let mut hint = format!(
            "抽屉 {total} 条（序列 {sequences}）· 源文件 {:.1} MB",
            bytes as f64 / (1024.0 * 1024.0)
        );
        if let Some((asset, frame)) = self.windows.get(&window_id).and_then(|bw| bw.scrub_current) {
            hint.push_str(&format!(" · 搓帧 {asset}#{frame}"));
        }
        Some(hint)
    }

    /// 把调度器里优先级最高的请求提交给解码池（每帧限量，避免抢占画布解码）。
    pub fn pump_drawer_requests(&mut self) {
        let visible = self
            .primary_window_id()
            .and_then(|id| self.windows.get(&id))
            .map(|bw| bw.drawer_visible.clone())
            .unwrap_or_default();
        self.scheduler.retain_viewport(&visible);
        let mut submitted = 0usize;
        while submitted < MAX_SUBMISSIONS_PER_FRAME {
            let Some(item) = self.scheduler.pop_next() else {
                break;
            };
            let Some(record) = self
                .library
                .as_ref()
                .and_then(|library| library.asset(item.asset_id))
            else {
                continue;
            };
            let path = record.preview_path().to_path_buf();
            self.paths.insert(item.asset_id, path);
            let req_id = item.req_id;
            if self.submit(
                BackendCommand::RequestThumbnail {
                    req_id,
                    asset_id: item.asset_id,
                    target_edge: DRAWER_THUMB_EDGE,
                },
                req_id,
                PendingTarget::Drawer(item.asset_id),
            ) {
                submitted += 1;
            }
        }
        // 取走取消日志：快速滚动时这里能验证滚出视口的旧请求确实被取消（见 M2-T3 验收）。
        let cancelled = self.scheduler.take_cancel_log();
        if let Some(last) = cancelled.last() {
            self.set_status(format!(
                "已取消 {} 个过期的缩略图请求（最近：{} {:?}）",
                cancelled.len(),
                last.req_id,
                last.reason
            ));
        }
    }

    /// 依据某个窗口的相机请求缺失纹理（LOD 缩略图 / 原图 / 超大图分块）。
    pub fn request_missing_textures(&mut self, window_id: WindowId) {
        let Some(bw) = self.windows.get(&window_id) else {
            return;
        };
        let camera = bw.camera.transform();
        let scene_items = bw.board.scene_items();
        let desired = build_desired_textures(&scene_items, &camera, 64);
        let mut requests = Vec::new();
        for key in desired {
            if bw.in_flight.contains_key(&key) || bw.renderer.renderer().has_texture(&key) {
                continue;
            }
            let asset = asset_of_key(&key);
            let Some(entry) = bw.board.asset(asset) else {
                continue;
            };
            requests.push((key, asset, entry.natural));
        }
        for (key, _asset, natural) in requests {
            let req_id = self.next_req_id();
            let command = match key {
                TextureKey::Thumbnail { asset, edge } => BackendCommand::RequestThumbnail {
                    req_id,
                    asset_id: asset,
                    target_edge: edge,
                },
                TextureKey::Full { asset } => BackendCommand::RequestFullOrTile {
                    req_id,
                    asset_id: asset,
                    tile_rect: None,
                },
                TextureKey::Tile {
                    asset,
                    tile_x,
                    tile_y,
                } => BackendCommand::RequestFullOrTile {
                    req_id,
                    asset_id: asset,
                    tile_rect: Some(tile_source_rect(natural, tile_x, tile_y)),
                },
            };
            if self.submit(
                command,
                req_id,
                PendingTarget::Board {
                    window: window_id,
                    key,
                },
            ) && let Some(bw) = self.windows.get_mut(&window_id)
            {
                bw.in_flight.insert(key, req_id);
            }
        }
    }
}

/// 抽屉卡片快照的缩略图回填（供 [`App::store_drawer_thumbnail`] 复用）。
fn set_card_thumbnail(window: &mut BoardWindow, asset: AssetId, texture_id: egui::TextureId) {
    if let Some(card) = window
        .drawer_assets
        .iter_mut()
        .find(|card| card.asset_id == asset)
    {
        card.thumbnail = Some(texture_id);
    }
}

/// 生成抽屉卡片快照（供 [`App::sync_drawer_assets`] 复用）。
pub fn build_drawer_assets(
    library: &crate::library::Library,
    thumbnails: &std::collections::HashMap<AssetId, egui::TextureHandle>,
) -> Vec<DrawerAsset> {
    let mut next: Vec<DrawerAsset> = Vec::with_capacity(library.assets().len());
    for asset in library.assets() {
        let mut card = DrawerAsset::new(asset.id, asset.name.clone(), asset.kind);
        card.tags = asset.tags.clone();
        card.natural_size = asset.size;
        card.frame_count = asset.frame_count.max(1);
        card.frame_start = asset.frame_start;
        card.thumbnail = thumbnails.get(&asset.id).map(|handle| handle.id());
        next.push(card);
    }
    next
}

/// 将小端 RGBA16F 线性浮点像素安全色调映射为 sRGB RGBA8（用于浏览画廊显示 EXR/HDR 缩略图）。
fn rgba16f_to_srgb_rgba8(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for px in bytes.chunks_exact(8) {
        for ch in 0..3 {
            let bits = u16::from_le_bytes([px[ch * 2], px[ch * 2 + 1]]);
            let lin = f16_to_f32(bits).max(0.0);
            let mapped = lin / (1.0 + lin);
            let srgb = mapped.powf(1.0 / 2.2).clamp(0.0, 1.0);
            out.push((srgb * 255.0 + 0.5) as u8);
        }
        out.push(255);
    }
    out
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x03ff) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign << 31)
        } else {
            let val = (frac as f32) * 2.0_f32.powi(-24);
            if sign != 0 { -val } else { val }
        }
    } else if exp == 31 {
        0.0
    } else {
        let f_exp = exp + (127 - 15);
        f32::from_bits((sign << 31) | (f_exp << 23) | (frac << 13))
    }
}
