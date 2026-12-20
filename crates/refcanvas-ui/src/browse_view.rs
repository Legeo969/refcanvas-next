//! 全工作区 Apple Finder + Photos 混合资产浏览器与多格式交互预览（图片 / EXR / 3D / 视频 / 音频 / PDF / 回收站）。
//!
//! - 顶部 28px 融合式多标签目录栏（激活标签无缝衔接下方路径栏）
//! - 42px Apple Finder 路径与控制栏：导航按钮组 + 面包屑路径 + 极细缩略图滑杆 + 无双框搜索胶囊
//! - 主画廊区：语义筛选胶囊条 + 暖金文件夹卡片 + Apple Photos 无套娃全幅圆角媒体画廊
//! - 右侧 Quick Inspector：
//!   - **3D 模型**：交互式 DX12 MatCap 视口（左键拖拽旋转、滚轮缩放、5 个预设机位、3 套材质球、网格/线框切换、一键截图入板）
//!   - **视频 / 音频**：零 Emoji 矢量播放控制条 + 居中对称律动波形舞台 + 拖拽节流 Seek
//!   - **PDF**：紧凑胶囊翻页控制条 + 一键将当前页入板
//!   - **图片 / EXR**：高清预览 + 一键添加到参考板

use std::path::{Path, PathBuf};

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Rect, Sense, Stroke, StrokeKind,
    Vec2, pos2, vec2,
};
use refcanvas_core::{AssetId, AssetKind};

use crate::icons::{Icon, icon_button, icon_button_round, icon_button_sized, paint_icon};
use crate::theme;

/// 浏览器中的子文件夹条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseFolder {
    /// 文件夹名称。
    pub name: String,
    /// 完整磁盘路径。
    pub path: PathBuf,
}

/// 浏览器中的单个媒体文件条目。
#[derive(Debug, Clone)]
pub struct BrowseMedia {
    /// 资产标识（用于在后台解码池与缩略图表中关联）。
    pub asset_id: AssetId,
    /// 文件名。
    pub name: String,
    /// 完整磁盘路径。
    pub path: PathBuf,
    /// 媒体类型。
    pub kind: AssetKind,
    /// 文件大小（字节）。
    pub byte_size: u64,
    /// 文件修改时间（Unix 秒，未知为 `0`）。
    pub modified_secs: u64,
    /// 已解码的 egui 缩略图纹理（未就绪时为 `None`）。
    pub thumbnail: Option<egui::TextureId>,
    /// 缩略图纹理真实像素尺寸（用于等比缩放防变形）。
    pub thumbnail_size: Option<[f32; 2]>,
}

/// 回收站中可恢复的参考板条目摘要。
#[derive(Debug, Clone)]
pub struct TrashedItemView {
    /// 回收站序号。
    pub index: usize,
    /// 文件名。
    pub name: String,
    /// 原始路径。
    pub path: PathBuf,
    /// 来源参考板名称。
    pub from_board: String,
}

/// 右侧 Quick Inspector 的实时多格式预览数据（3D 视口 / 视频当前帧 / PDF 当前页）。
#[derive(Debug, Clone)]
pub struct InspectorPreview {
    /// 当前预览纹理（3D 离屏帧 / 视频帧 / PDF 页）。
    pub texture: Option<egui::TextureId>,
    /// 当前预览纹理真实像素尺寸（用于等比缩放防变形）。
    pub texture_size: Option<[f32; 2]>,
    /// 详细元数据文案（例如 `12,480 顶点 · 24,100 面`、`1920×1080 · 30 fps`、`第 1 / 8 页`）。
    pub info_line: Option<String>,
    /// 缺依赖或加载中时的友好提示（如未检测到 ffmpeg / pdfium）。
    pub status_hint: Option<String>,
    /// 视频当前帧号。
    pub video_frame: u32,
    /// 视频估算总帧数。
    pub video_total_frames: u32,
    /// PDF 当前页码（0 起）。
    pub pdf_page: u32,
    /// PDF 总页数。
    pub pdf_total_pages: u32,
    /// 3D MatCap 材质预设（0=黏土, 1=金属, 2=暖陶）。
    pub matcap_preset: u8,
    /// 3D 视口是否显示地面网格与 RGB 坐标轴。
    pub show_grid_3d: bool,
    /// 3D 视口是否叠加模型线框。
    pub wireframe_3d: bool,
    /// 音视频当前是否处于播放中。
    pub media_playing: bool,
    /// 音视频当前播放位置（秒）。
    pub media_position_secs: f64,
    /// 音视频总时长（秒）。
    pub media_duration_secs: f64,
    /// 音视频音量（0.0..=1.0）。
    pub media_volume: f32,
    /// 音视频是否静音。
    pub media_muted: bool,
    /// 音视频播放倍速（默认 `1.0`）。
    pub media_speed: f32,
    /// 音视频是否循环播放。
    pub media_loop: bool,
    /// 实时 24 频段音频能量（范围 `0.0..=1.0`）。
    pub audio_levels: [f32; 24],
    /// 当前目录中第几首 / 总音频数（如 `Some((2, 12))`）。
    pub audio_track_index: Option<(usize, usize)>,
    /// 全屏模式下的高清原图/高清预览纹理。
    pub high_res_texture: Option<egui::TextureId>,
    /// 高清纹理像素尺寸。
    pub high_res_size: Option<[f32; 2]>,
    /// 窗口当前是否处于系统无边框全屏。
    pub os_fullscreen: bool,
}

impl Default for InspectorPreview {
    fn default() -> Self {
        Self {
            texture: None,
            texture_size: None,
            info_line: None,
            status_hint: None,
            video_frame: 0,
            video_total_frames: 0,
            pdf_page: 0,
            pdf_total_pages: 0,
            matcap_preset: 0,
            show_grid_3d: false,
            wireframe_3d: false,
            media_playing: false,
            media_position_secs: 0.0,
            media_duration_secs: 0.0,
            media_volume: 0.0,
            media_muted: false,
            media_speed: 1.0,
            media_loop: false,
            audio_levels: [0.0; 24],
            audio_track_index: None,
            high_res_texture: None,
            high_res_size: None,
            os_fullscreen: false,
        }
    }
}

/// 浏览器当前展示数据（每帧由 app 投影传入）。
#[derive(Debug, Clone, Default)]
pub struct BrowseViewData {
    /// 当前浏览的目录路径。
    pub current_dir: Option<PathBuf>,
    /// 是否可后退。
    pub can_back: bool,
    /// 是否可前进。
    pub can_forward: bool,
    /// 是否可返回上一级目录。
    pub can_up: bool,
    /// 当前目录的子文件夹列表。
    pub folders: Vec<BrowseFolder>,
    /// 当前目录的媒体文件列表。
    pub media: Vec<BrowseMedia>,
    /// 回收站条目列表。
    pub trashed: Vec<TrashedItemView>,
    /// 是否处于回收站视图。
    pub viewing_trash: bool,
    /// 右侧 Quick Inspector 的实时多格式预览数据。
    pub inspector: InspectorPreview,
    /// 顶部多标签目录栏（显示名 + 路径）。
    pub tabs: Vec<(String, PathBuf)>,
    /// 当前激活标签下标。
    pub active_tab: usize,
}

/// 资产浏览器排序维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowseSortBy {
    /// 按名称（小写字典序）。
    #[default]
    Name,
    /// 按修改时间（Unix 秒）。
    Modified,
    /// 按文件大小（字节）。
    Size,
}

/// 浏览器交互状态（跨帧保持）。
#[derive(Debug, Clone)]
pub struct BrowseViewState {
    /// 当前目录搜索词。
    pub query: String,
    /// 选中的类型过滤（`None` = 全部）。
    pub kind_filter: Option<AssetKind>,
    /// 当前排序维度。
    pub sort_by: BrowseSortBy,
    /// 是否降序排列。
    pub sort_desc: bool,
    /// 媒体卡片缩放宽度（Apple Photos 风格滑杆，默认 `172px`）。
    pub thumb_size: f32,
    /// 当前选中的媒体资产（用于驱动右侧 Quick Inspector）。
    pub selected: Option<AssetId>,
    /// 右侧预览舞台是否处于宽屏分屏展开态。
    pub inspector_expanded: bool,
    /// 是否打开沉浸式全屏预览舞台。
    pub quick_look_open: bool,
    /// 是否展平显示子目录全部素材（Flat View）。
    pub flat_view: bool,
    /// 音视频快进 / 快退步长（秒，与 `AppSettings.media_seek_step_secs` 同步）。
    pub seek_step_secs: f64,
    /// 全屏 HUD 自动隐藏延时（秒，与 `AppSettings.fullscreen_hud_hide_secs` 同步）。
    pub hud_hide_secs: f64,
    /// 新建文件夹轻量弹窗的输入名称。
    folder_prompt: Option<String>,
    /// 重命名轻量弹窗的 `(目标路径, 新名称)`。
    rename_prompt: Option<(PathBuf, String)>,
    /// 弹窗刚打开时请求自动聚焦输入框。
    prompt_needs_focus: bool,
    /// 上次拖动进度条触发实时 Seek 的时间戳（秒），用于节流防卡顿。
    last_seek_time: f64,
    /// 拖动进度条期间本地锁定的播放位置（秒），避免在途心跳回弹及松手发旧值。
    media_scrub_pos: Option<f64>,
    /// 全屏审图缩放倍率（`0.25..=8.0`，默认 `1.0`）。
    fs_zoom: f32,
    /// 全屏审图平移偏移（逻辑像素，默认 `[0.0, 0.0]`）。
    fs_pan: [f32; 2],
    /// 全屏预览上次记录的指针位置（用于判断鼠标是否真实移动 `> 2.5px`）。
    fs_last_pointer: Option<egui::Pos2>,
    /// 全屏预览悬浮 HUD 是否已由真实鼠标移动唤醒。
    fs_hud_revealed: bool,
    /// 全屏预览上次交互时间戳（秒；初始 `-100.0`，每次进入全屏时重新计时）。
    fs_last_activity: f64,
    /// 全屏悬浮 HUD 是否仍处于倒计时或淡出动画中（供渲染循环按需唤醒重绘）。
    fs_hud_timer_active: bool,
    /// 本次鼠标按住期间是否已触发过 OLE 源文件拖出（防重复进入模态拖拽）。
    ole_drag_fired: bool,
}

impl Default for BrowseViewState {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind_filter: None,
            sort_by: BrowseSortBy::Name,
            sort_desc: false,
            thumb_size: 172.0,
            selected: None,
            inspector_expanded: false,
            quick_look_open: false,
            flat_view: false,
            seek_step_secs: 5.0,
            hud_hide_secs: 1.8,
            folder_prompt: None,
            rename_prompt: None,
            prompt_needs_focus: false,
            last_seek_time: -1.0,
            media_scrub_pos: None,
            fs_zoom: 1.0,
            fs_pan: [0.0, 0.0],
            fs_last_pointer: None,
            fs_hud_revealed: false,
            fs_last_activity: -100.0,
            fs_hud_timer_active: false,
            ole_drag_fired: false,
        }
    }
}

/// 浏览器本帧产生的用户动作。
#[derive(Debug, Clone, Default)]
pub struct BrowseViewAction {
    /// 进入指定目录（点击文件夹或面包屑）。
    pub open_dir: Option<PathBuf>,
    /// 后退。
    pub go_back: bool,
    /// 前进。
    pub go_forward: bool,
    /// 上一级。
    pub go_up: bool,
    /// 刷新当前目录。
    pub refresh: bool,
    /// 切换子目录展平（Flat View）。
    pub toggle_flat_view: bool,
    /// 在当前目录创建子文件夹。
    pub create_folder: Option<String>,
    /// 原地重命名文件或文件夹 `(原路径, 新名称)`。
    pub rename_path: Option<(PathBuf, String)>,
    /// 请求后台解码可见的缩略图列表。
    pub request_thumbnails: Vec<AssetId>,
    /// 选中的媒体条目发生变化（用于触发 3D 模型加载 / 视频探测 / PDF 首页渲染）。
    pub selected_changed: Option<AssetId>,
    /// 将指定图片/EXR 媒体添加到当前参考板（`bool` = 是否同时切到参考板并聚焦）。
    pub add_to_board: Option<(AssetId, bool)>,
    /// 3D 视口左键拖拽旋转增量 `[dx, dy]`（逻辑像素）。
    pub orbit_3d: Option<[f32; 2]>,
    /// 3D 视口滚轮缩放因子（`None` 表示无变化）。
    pub zoom_3d: Option<f32>,
    /// 3D 预设机位切换（0=默认, 1=顶视, 2=前视, 3=左视, 4=右视）。
    pub camera_preset_3d: Option<u8>,
    /// 3D MatCap 材质预设切换（0=黏土, 1=金属, 2=暖陶）。
    pub matcap_preset_3d: Option<u8>,
    /// 视频跳转到指定帧号。
    pub seek_video_frame: Option<u32>,
    /// PDF 跳转到指定页码（0 起）。
    pub seek_pdf_page: Option<u32>,
    /// 将当前 3D 视角 / 视频帧 / PDF 页截屏为 PNG 并添加到参考板（`bool` = 是否切到参考板）。
    pub capture_preview_to_board: Option<bool>,
    /// 复制路径到剪贴板。
    pub copy_path: Option<PathBuf>,
    /// 从回收站恢复指定条目。
    pub restore_trash_index: Option<usize>,
    /// 清空回收站。
    pub empty_trash: bool,
    /// 切换到指定目录标签。
    pub select_tab: Option<usize>,
    /// 关闭指定目录标签。
    pub close_tab: Option<usize>,
    /// 新建目录标签（复制当前目录）。
    pub new_tab: bool,
    /// 切换 3D 地面网格与 RGB 坐标轴。
    pub toggle_grid_3d: bool,
    /// 切换 3D 模型线框叠加。
    pub toggle_wireframe_3d: bool,
    /// 在系统文件资源管理器中定位文件。
    pub reveal_in_explorer: Option<PathBuf>,
    /// 切换音视频播放 / 暂停。
    pub toggle_media_play: bool,
    /// 音视频跳转到指定秒数。
    pub seek_media_secs: Option<f64>,
    /// 调整音视频音量（0.0..=1.0）。
    pub set_media_volume: Option<f32>,
    /// 切换音视频静音状态。
    pub toggle_media_mute: bool,
    /// 停止当前音视频播放（关闭详情或切目录时）。
    pub stop_media: bool,
    /// 音视频相对跳转秒数（快退 `-5.0` / 快进 `+5.0`）。
    pub seek_media_relative: Option<f64>,
    /// 设置音视频播放倍速（`0.5 / 0.75 / 1.0 / 1.25 / 1.5 / 2.0`）。
    pub set_media_speed: Option<f32>,
    /// 切换音视频循环播放。
    pub toggle_media_loop: bool,
    /// 切换到上一曲音频。
    pub prev_audio_track: bool,
    /// 切换到下一曲音频。
    pub next_audio_track: bool,
    /// 进入或退出全屏预览舞台时发出，供 app 层切换高清原图与视口分辨率。
    pub fullscreen_changed: Option<bool>,
    /// 一键切换系统无边框真全屏（`F11`）。
    pub toggle_os_fullscreen: bool,
    /// 将选中的本地磁盘文件移入 Windows 系统回收站。
    pub trash_file: Option<PathBuf>,
    /// 发起 Win32 OLE `CF_HDROP` 原生拖拽，将源文件拖出到外部软件（PS / Blender 等）。
    pub drag_out_file: Option<PathBuf>,
}

impl BrowseViewState {
    /// 全屏预览 HUD 是否正在等待自动隐藏倒计时或淡出动画完成。
    pub fn fs_hud_timer_active(&self) -> bool {
        self.quick_look_open && self.fs_hud_timer_active
    }

    /// 在主区域中渲染 Apple 风格全工作区资产浏览器或回收站视图（绝不遮盖顶栏、侧栏和底栏）。
    pub fn show(&mut self, ui: &mut egui::Ui, data: &BrowseViewData) -> BrowseViewAction {
        let mut action = BrowseViewAction::default();

        if data.viewing_trash {
            self.show_trash_view(ui, data, &mut action);
            return action;
        }

        if !ui
            .ctx()
            .input(|i| i.pointer.button_down(egui::PointerButton::Primary))
        {
            self.ole_drag_fired = false;
        }

        // ── 0. 顶部 28px 融合式多标签目录栏 ──
        if !data.tabs.is_empty() {
            self.show_tab_bar(ui, data, &mut action);
        }

        // ── 1. 顶部 42px Apple Finder 路径与控制栏 ──
        self.show_toolbar(ui, data, &mut action);

        // 预先计算当前筛选并排序后的媒体序列，供全屏预览切图与快捷键导航复用。
        let query_lower = self.query.trim().to_ascii_lowercase();
        let mut sorted_filtered: Vec<&BrowseMedia> = data
            .media
            .iter()
            .filter(|m| {
                let kind_ok = self.kind_filter.is_none_or(|k| m.kind == k);
                let query_ok =
                    query_lower.is_empty() || m.name.to_ascii_lowercase().contains(&query_lower);
                kind_ok && query_ok
            })
            .collect();
        sort_media_refs(&mut sorted_filtered, self.sort_by, self.sort_desc);
        let filtered_media_ids: Vec<AssetId> =
            sorted_filtered.into_iter().map(|m| m.asset_id).collect();
        let nav_ids: Vec<AssetId> = if filtered_media_ids
            .iter()
            .any(|id| Some(*id) == self.selected)
        {
            filtered_media_ids
        } else {
            let mut all_sorted: Vec<&BrowseMedia> = data.media.iter().collect();
            sort_media_refs(&mut all_sorted, self.sort_by, self.sort_desc);
            all_sorted.into_iter().map(|m| m.asset_id).collect()
        };

        // ── 2. 右侧 Quick Inspector ──
        let selected_item = self
            .selected
            .and_then(|id| data.media.iter().find(|m| m.asset_id == id))
            .cloned();
        if let Some(item) = selected_item.as_ref() {
            let prompt_open = self.folder_prompt.is_some() || self.rename_prompt.is_some();
            let typing = prompt_open || ui.ctx().egui_wants_keyboard_input();
            let seek_step = self.seek_step_secs.max(1.0);
            if !typing {
                let (space, esc, left, right, bracket_l, bracket_r, pg_up, pg_dn, del, f2) =
                    ui.ctx().input(|i| {
                        (
                            i.key_pressed(egui::Key::Space),
                            i.key_pressed(egui::Key::Escape),
                            i.key_pressed(egui::Key::ArrowLeft),
                            i.key_pressed(egui::Key::ArrowRight),
                            i.key_pressed(egui::Key::OpenBracket),
                            i.key_pressed(egui::Key::CloseBracket),
                            i.key_pressed(egui::Key::PageUp),
                            i.key_pressed(egui::Key::PageDown),
                            i.key_pressed(egui::Key::Delete),
                            i.key_pressed(egui::Key::F2),
                        )
                    });
                let is_playable = matches!(item.kind, AssetKind::Video | AssetKind::Audio);

                if self.quick_look_open {
                    if esc {
                        self.set_fullscreen(false, &mut action);
                    } else if is_playable {
                        if space {
                            action.toggle_media_play = true;
                        }
                        if left {
                            action.seek_media_relative = Some(-seek_step);
                        } else if right {
                            action.seek_media_relative = Some(seek_step);
                        }
                        if bracket_l || pg_up {
                            self.step_selection(&nav_ids, -1, &mut action);
                        } else if bracket_r || pg_dn {
                            self.step_selection(&nav_ids, 1, &mut action);
                        }
                    } else if item.kind == AssetKind::Pdf {
                        if space {
                            self.set_fullscreen(false, &mut action);
                        } else if left {
                            let cur = data.inspector.pdf_page;
                            if cur > 0 {
                                action.seek_pdf_page = Some(cur.saturating_sub(1));
                            }
                        } else if right {
                            let total = data.inspector.pdf_total_pages.max(1);
                            let cur = data.inspector.pdf_page.min(total - 1);
                            if cur + 1 < total {
                                action.seek_pdf_page = Some(cur + 1);
                            }
                        } else if bracket_l || pg_up {
                            self.step_selection(&nav_ids, -1, &mut action);
                        } else if bracket_r || pg_dn {
                            self.step_selection(&nav_ids, 1, &mut action);
                        }
                    } else if space {
                        self.set_fullscreen(false, &mut action);
                    } else if left {
                        self.step_selection(&nav_ids, -1, &mut action);
                    } else if right {
                        self.step_selection(&nav_ids, 1, &mut action);
                    }
                } else if f2 {
                    self.rename_prompt = Some((item.path.clone(), item.name.clone()));
                    self.prompt_needs_focus = true;
                } else if del {
                    action.trash_file = Some(item.path.clone());
                } else if space {
                    self.set_fullscreen(true, &mut action);
                } else if is_playable {
                    if left {
                        action.seek_media_relative = Some(-seek_step);
                    } else if right {
                        action.seek_media_relative = Some(seek_step);
                    }
                }
            }
            self.show_inspector(ui, item, &data.inspector, &mut action);
        } else {
            self.set_fullscreen(false, &mut action);
        }

        // ── 3. 主画廊滚动区 ──
        self.show_gallery(ui, data, &mut action);

        // ── 4. 100% 沉浸式全屏预览舞台 ──
        let fs_item = self
            .selected
            .and_then(|id| data.media.iter().find(|m| m.asset_id == id))
            .cloned();
        if self.quick_look_open
            && let Some(item) = fs_item.as_ref()
        {
            self.show_fullscreen_stage(ui.ctx(), item, &data.inspector, &nav_ids, &mut action);
        }

        // ── 5. 新建文件夹 / 重命名居中轻量弹窗 ──
        self.show_prompts(ui.ctx(), &mut action);

        action
    }

    fn show_prompts(&mut self, ctx: &egui::Context, action: &mut BrowseViewAction) {
        if self.folder_prompt.is_none() && self.rename_prompt.is_none() {
            return;
        }
        let is_folder = self.folder_prompt.is_some();
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if esc {
            self.folder_prompt = None;
            self.rename_prompt = None;
            self.prompt_needs_focus = false;
            return;
        }

        let screen = ctx.content_rect();
        let card_size = vec2(360.0_f32.min((screen.width() - 32.0).max(260.0)), 142.0);
        let card_rect = Rect::from_center_size(screen.center(), card_size);

        let mut cancel = false;
        let mut confirm = false;
        let mut needs_focus = self.prompt_needs_focus;

        // 半透明遮罩
        egui::Area::new(egui::Id::unique("refcanvas-browse-prompt-backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (bg_rect, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    bg_rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied_const(6, 7, 10, 140),
                );
                if bg_resp.clicked() {
                    cancel = true;
                }
            });

        // 磨砂居中对话框
        egui::Area::new(egui::Id::unique("refcanvas-browse-prompt-modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(card_rect.min)
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(card_rect.size(), Sense::hover());
                ui.painter()
                    .add(theme::SHADOW_POPOVER.as_shape(r, CornerRadius::same(14)));
                theme::paint_glass_card(
                    ui.painter(),
                    r,
                    14,
                    theme::BG_GLASS_CARD,
                    theme::BORDER_STRONG,
                );

                ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink(16.0)), |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let (ic_r, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(ic_r.center(), vec2(14.5, 14.5)),
                            if is_folder {
                                Icon::FolderPlus
                            } else {
                                Icon::Rename
                            },
                            theme::EMERALD_TEXT,
                        );
                        ui.label(
                            egui::RichText::new(if is_folder {
                                "新建文件夹"
                            } else {
                                "重命名"
                            })
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        );
                    });

                    let edit_id = egui::Id::unique(if is_folder {
                        "refcanvas-new-folder-input"
                    } else {
                        "refcanvas-rename-input"
                    });
                    let buf: &mut String = if let Some(ref mut name) = self.folder_prompt {
                        name
                    } else {
                        &mut self
                            .rename_prompt
                            .as_mut()
                            .expect("rename prompt checked")
                            .1
                    };
                    let hint = if is_folder {
                        "输入文件夹名称..."
                    } else {
                        "输入新名称..."
                    };
                    let resp = ui.add_sized(
                        vec2(ui.available_width(), 30.0),
                        egui::TextEdit::singleline(buf)
                            .id(edit_id)
                            .margin(Margin::symmetric(10, 6))
                            .font(FontId::proportional(12.5))
                            .text_color(theme::TEXT_PRIMARY)
                            .hint_text(
                                egui::RichText::new(hint)
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            ),
                    );
                    if needs_focus {
                        resp.request_focus();
                        needs_focus = false;
                    }
                    if (resp.lost_focus() || resp.has_focus())
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        confirm = true;
                    }

                    let can_submit = !buf.trim().is_empty();
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add_enabled_ui(can_submit, |ui| {
                                if theme::primary_button(
                                    ui,
                                    if is_folder { "创建" } else { "确认" },
                                )
                                .clicked()
                                {
                                    confirm = true;
                                }
                            });
                            if theme::secondary_button(ui, "取消").clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
            });

        self.prompt_needs_focus = needs_focus;

        if cancel {
            self.folder_prompt = None;
            self.rename_prompt = None;
            self.prompt_needs_focus = false;
            return;
        }
        if confirm {
            if let Some(name) = self.folder_prompt.take() {
                let trimmed = name.trim().to_string();
                if !trimmed.is_empty() {
                    action.create_folder = Some(trimmed);
                }
            } else if let Some((path, new_name)) = self.rename_prompt.take() {
                let trimmed = new_name.trim().to_string();
                let old_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if !trimmed.is_empty() && trimmed != old_name {
                    action.rename_path = Some((path, trimmed));
                }
            }
            self.prompt_needs_focus = false;
        }
    }

    fn reset_fs_view(&mut self) {
        self.fs_zoom = 1.0;
        self.fs_pan = [0.0, 0.0];
    }

    fn set_fullscreen(&mut self, open: bool, action: &mut BrowseViewAction) {
        if self.quick_look_open != open {
            self.quick_look_open = open;
            self.reset_fs_view();
            self.fs_hud_revealed = false;
            self.fs_last_pointer = None;
            self.fs_last_activity = -100.0;
            self.fs_hud_timer_active = false;
            action.fullscreen_changed = Some(open);
        }
    }

    fn step_selection(&mut self, nav_ids: &[AssetId], delta: isize, action: &mut BrowseViewAction) {
        if nav_ids.len() <= 1 {
            return;
        }
        let Some(cur_id) = self.selected else {
            return;
        };
        let Some(cur_idx) = nav_ids.iter().position(|&id| id == cur_id) else {
            return;
        };
        let len = nav_ids.len() as isize;
        let next_idx = ((cur_idx as isize + delta).rem_euclid(len)) as usize;
        let next_id = nav_ids[next_idx];
        if next_id != cur_id {
            self.selected = Some(next_id);
            self.media_scrub_pos = None;
            self.reset_fs_view();
            action.selected_changed = Some(next_id);
        }
    }

    fn show_tab_bar(
        &mut self,
        ui: &mut egui::Ui,
        data: &BrowseViewData,
        action: &mut BrowseViewAction,
    ) {
        let frame = egui::Frame::NONE
            .fill(theme::BG_TITLEBAR)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::ZERO);
        egui::Panel::top("refcanvas-browse-tabs")
            .exact_size(28.0)
            .frame(frame)
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                // 先绘制整条底边 1px hairline，随后激活标签用 BG_SURFACE 无缝覆盖衔接下方工具栏
                theme::paint_panel_edge(ui.painter(), bar_rect, theme::PanelEdge::Bottom);

                let content_rect = Rect::from_min_max(
                    pos2(bar_rect.left() + 10.0, bar_rect.top() + 3.0),
                    pos2(bar_rect.right() - 10.0, bar_rect.bottom()),
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(content_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Max)),
                );
                child.spacing_mut().item_spacing.x = 3.0;

                let tab_count = data.tabs.len();
                let tab_h = content_rect.height();

                for (idx, (label, _)) in data.tabs.iter().enumerate() {
                    let active = idx == data.active_tab;
                    let display = truncate_name(label, 22);
                    let font = FontId::proportional(11.5);
                    let galley = child.painter().layout_no_wrap(
                        display.clone(),
                        font.clone(),
                        if active {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::TEXT_MUTED
                        },
                    );
                    let close_slot = if tab_count > 1 { 18.0 } else { 0.0 };
                    let tab_w = (26.0 + galley.size().x + close_slot + 10.0).clamp(76.0, 210.0);
                    let tab_y_offset = if active { 0.0 } else { 2.0 };
                    let (slot_rect, _) =
                        child.allocate_exact_size(vec2(tab_w, tab_h), Sense::hover());
                    let tab_rect = Rect::from_min_max(
                        pos2(slot_rect.left(), slot_rect.top() + tab_y_offset),
                        pos2(
                            slot_rect.right(),
                            if active {
                                slot_rect.bottom()
                            } else {
                                slot_rect.bottom() - 3.0
                            },
                        ),
                    );
                    let tab_id = child.scope_id().with(("browse-tab", idx));
                    let tab_resp = child
                        .interact(tab_rect, tab_id, Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);

                    let close_rect = Rect::from_center_size(
                        pos2(tab_rect.right() - 12.0, tab_rect.center().y),
                        vec2(16.0, 16.0),
                    );
                    let close_hovered = tab_count > 1 && child.rect_contains_pointer(close_rect);
                    let is_hovered = tab_resp.hovered() || close_hovered;

                    let painter = child.painter();
                    if active {
                        let cr = CornerRadius {
                            nw: 7,
                            ne: 7,
                            sw: 0,
                            se: 0,
                        };
                        painter.rect_filled(tab_rect, cr, theme::BG_SURFACE);
                        // 左侧与右侧轻柔 hairline，底部开放无缝衔接 toolbar
                        let x_l = tab_rect.left() + 0.5;
                        let x_r = tab_rect.right() - 0.5;
                        let y_t = tab_rect.top() + 0.5;
                        painter.line_segment(
                            [pos2(x_l, tab_rect.bottom()), pos2(x_l, y_t + 6.0)],
                            Stroke::new(1.0, theme::HAIRLINE),
                        );
                        painter.line_segment(
                            [pos2(x_r, tab_rect.bottom()), pos2(x_r, y_t + 6.0)],
                            Stroke::new(1.0, theme::HAIRLINE),
                        );
                        // 顶部柔和 1.5px Emerald 指示线
                        painter.line_segment(
                            [
                                pos2(tab_rect.left() + 10.0, tab_rect.top() + 1.0),
                                pos2(tab_rect.right() - 10.0, tab_rect.top() + 1.0),
                            ],
                            Stroke::new(1.5, theme::EMERALD),
                        );
                    } else if is_hovered {
                        painter.rect_filled(
                            tab_rect,
                            CornerRadius::same(6),
                            Color32::from_rgba_unmultiplied(41, 44, 53, 140),
                        );
                    }

                    // 文件夹微型矢量图标
                    let icon_rect = Rect::from_center_size(
                        pos2(tab_rect.left() + 14.0, tab_rect.center().y),
                        vec2(12.0, 12.0),
                    );
                    paint_icon(
                        painter,
                        icon_rect,
                        Icon::Folder,
                        if active {
                            theme::FOLDER_GOLD
                        } else if is_hovered {
                            theme::TEXT_SECONDARY
                        } else {
                            theme::TEXT_MUTED
                        },
                    );

                    // 标签文本
                    let text_col = if active {
                        theme::TEXT_PRIMARY
                    } else if is_hovered {
                        theme::TEXT_SECONDARY
                    } else {
                        theme::TEXT_MUTED
                    };
                    let text_clip = Rect::from_min_max(
                        pos2(tab_rect.left() + 24.0, tab_rect.top()),
                        pos2(
                            (tab_rect.right() - close_slot - 4.0).max(tab_rect.left() + 28.0),
                            tab_rect.bottom(),
                        ),
                    );
                    child.painter_at(text_clip).text(
                        pos2(tab_rect.left() + 24.0, tab_rect.center().y),
                        Align2::LEFT_CENTER,
                        &display,
                        font,
                        text_col,
                    );

                    // 关闭小叉（仅在多标签且悬停或激活时显现）
                    let mut closed_this = false;
                    if tab_count > 1 && (active || is_hovered) {
                        let close_resp = child
                            .interact(close_rect, tab_id.with("close"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        if close_resp.hovered() {
                            child.painter().circle_filled(
                                close_rect.center(),
                                7.0,
                                theme::BG_HOVER,
                            );
                        }
                        paint_icon(
                            child.painter(),
                            Rect::from_center_size(close_rect.center(), vec2(9.0, 9.0)),
                            Icon::CloseSmall,
                            if close_resp.hovered() {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_MUTED
                            },
                        );
                        if close_resp.on_hover_text("关闭标签页").clicked() {
                            action.close_tab = Some(idx);
                            closed_this = true;
                        }
                    }

                    if !closed_this && tab_resp.on_hover_text(label).clicked() {
                        action.select_tab = Some(idx);
                    }
                }

                // 新建标签页 `+`
                let (plus_slot, _) = child.allocate_exact_size(vec2(26.0, tab_h), Sense::hover());
                let plus_rect = Rect::from_center_size(
                    pos2(plus_slot.center().x, plus_slot.center().y - 1.0),
                    vec2(20.0, 20.0),
                );
                let mut plus_ui = child.new_child(egui::UiBuilder::new().max_rect(plus_rect));
                if icon_button_sized(
                    &mut plus_ui,
                    Icon::Plus,
                    vec2(20.0, 20.0),
                    11.0,
                    false,
                    false,
                    "新建目录标签页",
                )
                .clicked()
                {
                    action.new_tab = true;
                }
            });
    }

    fn show_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        data: &BrowseViewData,
        action: &mut BrowseViewAction,
    ) {
        let frame = egui::Frame::NONE
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::symmetric(12, 0));

        let panel_resp = egui::Panel::top("refcanvas-browse-toolbar")
            .exact_size(42.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;

                    ui.add_enabled_ui(data.can_back, |ui| {
                        if icon_button(ui, Icon::Back, false, false, "后退").clicked() {
                            self.media_scrub_pos = None;
                            action.go_back = true;
                        }
                    });
                    ui.add_enabled_ui(data.can_forward, |ui| {
                        if icon_button(ui, Icon::Forward, false, false, "前进").clicked() {
                            self.media_scrub_pos = None;
                            action.go_forward = true;
                        }
                    });
                    ui.add_enabled_ui(data.can_up, |ui| {
                        if icon_button(ui, Icon::Up, false, false, "返回上一级目录").clicked()
                        {
                            self.media_scrub_pos = None;
                            action.go_up = true;
                        }
                    });
                    if icon_button(ui, Icon::Refresh, false, false, "刷新当前目录").clicked()
                    {
                        action.refresh = true;
                    }
                    if icon_button(
                        ui,
                        Icon::Layers,
                        self.flat_view,
                        false,
                        "展平显示子目录全部素材",
                    )
                    .clicked()
                    {
                        action.toggle_flat_view = true;
                    }
                    ui.add_enabled_ui(data.current_dir.is_some(), |ui| {
                        if icon_button(ui, Icon::FolderPlus, false, false, "在当前目录新建文件夹")
                            .clicked()
                        {
                            self.folder_prompt = Some(String::new());
                            self.prompt_needs_focus = true;
                        }
                    });

                    ui.add_space(4.0);
                    theme::v_divider(ui, 16.0);
                    ui.add_space(4.0);

                    // Apple Finder 面包屑路径
                    if let Some(dir) = data.current_dir.as_deref() {
                        let segments = breadcrumb_segments(dir);
                        let max_show = 5usize;
                        let start = segments.len().saturating_sub(max_show);
                        if start > 0 {
                            ui.label(egui::RichText::new("…").size(12.0).color(theme::TEXT_MUTED));
                        }
                        for (idx, (label, path)) in segments[start..].iter().enumerate() {
                            if idx > 0 || start > 0 {
                                let (sep_r, _) =
                                    ui.allocate_exact_size(vec2(11.0, 14.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    Rect::from_center_size(sep_r.center(), vec2(8.0, 8.0)),
                                    Icon::ChevronRight,
                                    theme::TEXT_MUTED,
                                );
                            }
                            let is_last = start + idx + 1 == segments.len();
                            let font = FontId::proportional(12.0);
                            let galley = ui.painter().layout_no_wrap(
                                label.clone(),
                                font.clone(),
                                theme::TEXT_PRIMARY,
                            );
                            let pad_x = 6.0;
                            let pill_w = galley.size().x + pad_x * 2.0;
                            let (pill_rect, seg_resp) = ui.allocate_exact_size(
                                vec2(pill_w, 24.0),
                                if is_last {
                                    Sense::hover()
                                } else {
                                    Sense::click()
                                },
                            );
                            let text_col = if is_last {
                                theme::TEXT_PRIMARY
                            } else if seg_resp.hovered() {
                                ui.painter().rect_filled(
                                    pill_rect,
                                    CornerRadius::same(6),
                                    theme::BG_HOVER,
                                );
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            ui.painter().text(
                                pill_rect.center(),
                                Align2::CENTER_CENTER,
                                label,
                                font,
                                text_col,
                            );
                            if !is_last
                                && seg_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(path.to_string_lossy().as_ref())
                                    .clicked()
                            {
                                self.media_scrub_pos = None;
                                action.open_dir = Some(path.clone());
                            }
                        }
                    } else {
                        ui.label(
                            egui::RichText::new("请在左侧选择一个磁盘或文件夹")
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                    }

                    // 右侧控制组：搜索胶囊 + 缩略图尺寸自绘滑杆
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // 大网格图标提示（点击放大）
                        if icon_button_sized(
                            ui,
                            Icon::Grid,
                            vec2(22.0, 22.0),
                            13.5,
                            false,
                            false,
                            "放大缩略图",
                        )
                        .clicked()
                        {
                            self.thumb_size = (self.thumb_size + 28.0).clamp(110.0, 260.0);
                        }

                        let (slider_resp, _) = theme::studio_slider_f32(
                            ui,
                            &mut self.thumb_size,
                            110.0..=260.0,
                            88.0,
                            theme::TEXT_SECONDARY,
                            true,
                        );
                        slider_resp.on_hover_text(format!("缩略图大小 {:.0}px", self.thumb_size));

                        // 小网格图标提示（点击缩小）
                        if icon_button_sized(
                            ui,
                            Icon::Grid,
                            vec2(20.0, 20.0),
                            10.0,
                            false,
                            false,
                            "缩小缩略图",
                        )
                        .clicked()
                        {
                            self.thumb_size = (self.thumb_size - 28.0).clamp(110.0, 260.0);
                        }

                        theme::v_divider(ui, 16.0);

                        theme::studio_search_field(ui, &mut self.query, "搜索文件名...", 176.0);
                    });
                });
            });

        theme::paint_panel_edge(
            ui.painter(),
            panel_resp.response.rect,
            theme::PanelEdge::Bottom,
        );
    }

    fn show_fullscreen_stage(
        &mut self,
        ctx: &egui::Context,
        item: &BrowseMedia,
        inspector: &InspectorPreview,
        nav_ids: &[AssetId],
        action: &mut BrowseViewAction,
    ) {
        let screen = ctx.content_rect();
        let is_audio = item.kind == AssetKind::Audio;
        let is_video = item.kind == AssetKind::Video;
        let is_playable = is_audio || is_video;
        let is_3d = item.kind == AssetKind::Model3D;
        let is_pdf = item.kind == AssetKind::Pdf;
        let is_image = matches!(item.kind, AssetKind::Image | AssetKind::ExrHdr);

        let cur_pos = nav_ids
            .iter()
            .position(|&id| id == item.asset_id)
            .map(|i| (i + 1, nav_ids.len()));

        egui::Area::new(egui::Id::unique("refcanvas-fullscreen-stage"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                // 100% 不透明纯黑影院底色，彻底隔绝背后任何界面元素
                let (bg_rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(bg_rect, CornerRadius::ZERO, Color32::BLACK);

                // ── 检测真实鼠标移动与自动隐藏 HUD（默认零 UI，仅鼠标移动 > 2.5px 才唤醒） ──
                let now = ctx.input(|i| i.time);
                let (pointer_pos, any_dragging) = ctx.input(|i| {
                    let pos = i.pointer.hover_pos().or(i.pointer.interact_pos());
                    let dragging = i.pointer.any_down();
                    (pos, dragging)
                });
                let pointer_moved = match (pointer_pos, self.fs_last_pointer) {
                    (Some(cur), Some(prev)) => cur.distance(prev) > 2.5,
                    _ => false,
                };
                self.fs_last_pointer = pointer_pos;
                if pointer_moved {
                    self.fs_hud_revealed = true;
                    self.fs_last_activity = now;
                }
                let hovering_hud_zone = pointer_pos.is_some_and(|p| {
                    p.y <= bg_rect.top() + 56.0
                        || p.y >= bg_rect.bottom() - 120.0
                        || (nav_ids.len() > 1
                            && (p.x <= bg_rect.left() + 64.0 || p.x >= bg_rect.right() - 64.0))
                });
                let extending_hud = self.fs_hud_revealed && (hovering_hud_zone || any_dragging);
                if extending_hud {
                    self.fs_last_activity = now;
                }
                let hide_delay = self.hud_hide_secs.clamp(0.5, 10.0);
                let hud_alpha = if !self.fs_hud_revealed {
                    0.0_f32
                } else {
                    let elapsed = (now - self.fs_last_activity).max(0.0);
                    if elapsed < hide_delay {
                        1.0_f32
                    } else {
                        let fade_t = ((elapsed - hide_delay) / 0.25).clamp(0.0, 1.0);
                        (1.0 - fade_t) as f32
                    }
                };
                if self.fs_hud_revealed && hud_alpha <= 0.02 {
                    self.fs_hud_revealed = false;
                }
                let hud_alpha = if self.fs_hud_revealed { hud_alpha } else { 0.0 };
                self.fs_hud_timer_active =
                    self.fs_hud_revealed && hud_alpha > 0.02 && !extending_hud;
                if self.fs_hud_timer_active {
                    let elapsed = (now - self.fs_last_activity).max(0.0);
                    if elapsed >= hide_delay {
                        ctx.request_repaint();
                    } else {
                        ctx.request_repaint_after(std::time::Duration::from_millis(250));
                    }
                }

                // ── 100% Edge-to-Edge 全屏画布（零四周硬扣留白） ──
                let content_area = bg_rect;
                let stage = bg_rect;

                if is_audio {
                    let audio_w = (bg_rect.width() - 96.0).clamp(360.0, 960.0);
                    let audio_h = (bg_rect.height() - 220.0).clamp(260.0, 540.0);
                    let audio_rect = Rect::from_center_size(
                        pos2(bg_rect.center().x, bg_rect.center().y - 12.0),
                        vec2(audio_w, audio_h),
                    );
                    theme::paint_glass_card(
                        ui.painter(),
                        audio_rect,
                        16,
                        Color32::from_rgba_unmultiplied(18, 20, 26, 238),
                        theme::BORDER_SUBTLE,
                    );
                    let stage_click = ui
                        .interact(
                            audio_rect,
                            ui.scope_id().with("fs-audio-stage-click"),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    paint_audio_stage(ui, audio_rect, &item.name, inspector, true);
                    if stage_click.clicked() {
                        action.toggle_media_play = true;
                    }
                } else if is_image {
                    let (tex, tex_size) = if let Some(hi) = inspector.high_res_texture {
                        (Some(hi), inspector.high_res_size.or(inspector.texture_size))
                    } else if let Some(t) = inspector.texture {
                        (Some(t), inspector.texture_size)
                    } else {
                        (item.thumbnail, item.thumbnail_size)
                    };

                    let stage_resp = ui.interact(
                        content_area,
                        ui.scope_id().with("fs-image-stage"),
                        Sense::click_and_drag(),
                    );
                    let stage_resp = if stage_resp.dragged() {
                        stage_resp.on_hover_cursor(CursorIcon::Grabbing)
                    } else if self.fs_zoom > 1.01 {
                        stage_resp.on_hover_cursor(CursorIcon::Grab)
                    } else {
                        stage_resp
                    };

                    if let Some(tex) = tex {
                        let base_rect = fit_rect_aspect(stage, tex_size);

                        // 滚轮以鼠标光标锚定缩放（0.25..=8.0）
                        if stage_resp.hovered() {
                            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                            if scroll.abs() > 0.5 {
                                let old_z = self.fs_zoom.clamp(0.25, 8.0);
                                let factor = if scroll > 0.0 { 1.14 } else { 1.0 / 1.14 };
                                let new_z = (old_z * factor).clamp(0.25, 8.0);
                                if (new_z - old_z).abs() > 1e-4 {
                                    let anchor = ui
                                        .input(|i| i.pointer.hover_pos())
                                        .unwrap_or(base_rect.center());
                                    let img_center =
                                        base_rect.center() + vec2(self.fs_pan[0], self.fs_pan[1]);
                                    let rel = anchor - img_center;
                                    let k = new_z / old_z;
                                    let new_center = anchor - rel * k;
                                    let new_pan = new_center - base_rect.center();
                                    self.fs_zoom = new_z;
                                    self.fs_pan = [new_pan.x, new_pan.y];
                                }
                            }
                        }

                        // 左键拖拽平移
                        if stage_resp.dragged() {
                            let d = stage_resp.drag_delta();
                            self.fs_pan[0] += d.x;
                            self.fs_pan[1] += d.y;
                        }

                        // 双击复位 100% / 适应
                        if stage_resp.double_clicked() {
                            self.reset_fs_view();
                        }

                        let draw_size = base_rect.size() * self.fs_zoom;
                        let draw_center = base_rect.center() + vec2(self.fs_pan[0], self.fs_pan[1]);
                        let draw_rect = Rect::from_center_size(draw_center, draw_size);
                        ui.painter_at(content_area).image(
                            tex,
                            draw_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let msg = inspector
                            .status_hint
                            .as_deref()
                            .unwrap_or("正在加载预览...");
                        paint_stage_placeholder(ui, stage, item.kind, msg);
                    }
                } else {
                    // Video / 3D / PDF
                    let (tex, tex_size) = if is_pdf {
                        if let Some(hi) = inspector.high_res_texture {
                            (Some(hi), inspector.high_res_size.or(inspector.texture_size))
                        } else if let Some(t) = inspector.texture {
                            (Some(t), inspector.texture_size)
                        } else {
                            (item.thumbnail, item.thumbnail_size)
                        }
                    } else if let Some(t) = inspector.texture {
                        (Some(t), inspector.texture_size)
                    } else {
                        (item.thumbnail, item.thumbnail_size)
                    };

                    let sense = if is_3d {
                        Sense::click_and_drag()
                    } else if is_video {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let stage_resp = ui.interact(stage, ui.scope_id().with("fs-rich-stage"), sense);
                    let stage_resp = if is_3d {
                        stage_resp.on_hover_cursor(CursorIcon::Grab)
                    } else if is_video {
                        stage_resp.on_hover_cursor(CursorIcon::PointingHand)
                    } else {
                        stage_resp
                    };

                    if let Some(tex) = tex {
                        let fit_rect = fit_rect_aspect(stage, tex_size);
                        ui.painter_at(stage).image(
                            tex,
                            fit_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let msg = inspector
                            .status_hint
                            .as_deref()
                            .unwrap_or("正在加载预览...");
                        paint_stage_placeholder(ui, stage, item.kind, msg);
                    }

                    if is_video {
                        if stage_resp.clicked() {
                            action.toggle_media_play = true;
                        }
                    } else if is_3d {
                        if stage_resp.dragged() {
                            let d = stage_resp.drag_delta();
                            if d.x.abs() > 0.01 || d.y.abs() > 0.01 {
                                action.orbit_3d = Some([d.x, d.y]);
                            }
                        }
                        if stage_resp.hovered() {
                            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                            if scroll.abs() > 0.5 {
                                action.zoom_3d = Some(if scroll > 0.0 { 0.88 } else { 1.14 });
                            }
                        }
                    }
                }

                // ── 悬浮 HUD（默认零 UI；鼠标移动唤出，静止 1.8s 后 0.25s 平滑淡出） ──
                if hud_alpha > 0.02 {
                    ui.scope(|ui| {
                        ui.multiply_opacity(hud_alpha);

                        if is_video && !inspector.media_playing {
                            paint_video_play_overlay(ui.painter(), stage.center(), 72.0);
                        }

                        // 柔和顶部向下淡出渐变遮罩（无生硬实心顶栏框）
                        let bands = 6_usize;
                        let top_grad_h = 84.0_f32;
                        for i in 0..bands {
                            let t0 = i as f32 / bands as f32;
                            let t1 = (i + 1) as f32 / bands as f32;
                            let a = ((1.0 - t0).powf(1.6) * 188.0).round() as u8;
                            let band_r = Rect::from_min_max(
                                pos2(bg_rect.left(), bg_rect.top() + top_grad_h * t0),
                                pos2(bg_rect.right(), bg_rect.top() + top_grad_h * t1 + 0.5),
                            );
                            ui.painter().rect_filled(
                                band_r,
                                CornerRadius::ZERO,
                                Color32::from_rgba_unmultiplied(0, 0, 0, a),
                            );
                        }

                        // 柔和底部向上淡出渐变遮罩
                        let bot_grad_h = if is_playable { 132.0_f32 } else { 92.0_f32 };
                        for i in 0..bands {
                            let t0 = i as f32 / bands as f32;
                            let t1 = (i + 1) as f32 / bands as f32;
                            let a = (t1.powf(1.6) * 204.0).round() as u8;
                            let band_r = Rect::from_min_max(
                                pos2(
                                    bg_rect.left(),
                                    bg_rect.bottom() - bot_grad_h + bot_grad_h * t0,
                                ),
                                pos2(
                                    bg_rect.right(),
                                    bg_rect.bottom() - bot_grad_h + bot_grad_h * t1 + 0.5,
                                ),
                            );
                            ui.painter().rect_filled(
                                band_r,
                                CornerRadius::ZERO,
                                Color32::from_rgba_unmultiplied(0, 0, 0, a),
                            );
                        }

                        // 3D 左下角操作提示微胶囊
                        if is_3d && bg_rect.width() > 960.0 {
                            let hint_text = "左键拖拽旋转 · 滚轮缩放";
                            let hint_font = FontId::proportional(10.5);
                            let hint_g = ui.painter().layout_no_wrap(
                                hint_text.to_string(),
                                hint_font.clone(),
                                theme::TEXT_SECONDARY,
                            );
                            let hint_rect = Rect::from_min_size(
                                pos2(bg_rect.left() + 20.0, bg_rect.bottom() - 46.0),
                                vec2(hint_g.size().x + 14.0, 22.0),
                            );
                            ui.painter().rect_filled(
                                hint_rect,
                                CornerRadius::same(6),
                                Color32::from_rgba_unmultiplied(18, 20, 26, 205),
                            );
                            ui.painter().rect_stroke(
                                hint_rect,
                                CornerRadius::same(6),
                                Stroke::new(1.0, theme::HAIRLINE),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                hint_rect.center(),
                                Align2::CENTER_CENTER,
                                hint_text,
                                hint_font,
                                theme::TEXT_SECONDARY,
                            );
                        }

                        // 图片右下角轻悬浮毛玻璃缩放胶囊（− / 100% / + / 适应）
                        if is_image {
                            let pill_w = 180.0_f32;
                            let pill_h = 34.0_f32;
                            let pill_rect = Rect::from_min_size(
                                pos2(
                                    bg_rect.right() - pill_w - 20.0,
                                    bg_rect.bottom() - pill_h - 18.0,
                                ),
                                vec2(pill_w, pill_h),
                            );
                            ui.painter().add(
                                theme::SHADOW_FLOATING.as_shape(pill_rect, CornerRadius::same(17)),
                            );
                            theme::paint_glass_card(
                                ui.painter(),
                                pill_rect,
                                17,
                                theme::BG_GLASS_CARD,
                                theme::BORDER_STRONG,
                            );
                            let pill_inner = pill_rect.shrink2(vec2(7.0, 0.0));
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(pill_inner)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.set_min_height(pill_h);
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    if icon_button_round(
                                        ui,
                                        Icon::Minus,
                                        24.0,
                                        11.0,
                                        false,
                                        false,
                                        "缩小",
                                    )
                                    .clicked()
                                    {
                                        let next = (self.fs_zoom / 1.25).clamp(0.25, 8.0);
                                        let k = next / self.fs_zoom.max(0.01);
                                        self.fs_zoom = next;
                                        self.fs_pan[0] *= k;
                                        self.fs_pan[1] *= k;
                                    }
                                    let zoom_text = format!("{:.0}%", self.fs_zoom * 100.0);
                                    let (z_rect, z_resp) =
                                        ui.allocate_exact_size(vec2(46.0, 24.0), Sense::click());
                                    if z_resp.hovered() {
                                        ui.painter().rect_filled(
                                            z_rect,
                                            CornerRadius::same(6),
                                            theme::BG_HOVER,
                                        );
                                    }
                                    ui.painter().text(
                                        z_rect.center(),
                                        Align2::CENTER_CENTER,
                                        zoom_text,
                                        FontId::monospace(11.0),
                                        theme::TEXT_PRIMARY,
                                    );
                                    if z_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("重置为适应窗口")
                                        .clicked()
                                    {
                                        self.reset_fs_view();
                                    }
                                    if icon_button_round(
                                        ui,
                                        Icon::Plus,
                                        24.0,
                                        11.0,
                                        false,
                                        false,
                                        "放大",
                                    )
                                    .clicked()
                                    {
                                        let next = (self.fs_zoom * 1.25).clamp(0.25, 8.0);
                                        let k = next / self.fs_zoom.max(0.01);
                                        self.fs_zoom = next;
                                        self.fs_pan[0] *= k;
                                        self.fs_pan[1] *= k;
                                    }
                                    theme::v_divider(ui, 14.0);
                                    if segmented_item(ui, "适应", (self.fs_zoom - 1.0).abs() < 0.02)
                                        .on_hover_text("复位缩放与平移（双击画面也可复位）")
                                        .clicked()
                                    {
                                        self.reset_fs_view();
                                    }
                                },
                            );
                        } else if is_playable {
                            let bar_w = (bg_rect.width() - 96.0).clamp(500.0, 920.0);
                            let bar_h = 72.0_f32;
                            let bar_rect = Rect::from_center_size(
                                pos2(bg_rect.center().x, bg_rect.bottom() - 54.0),
                                vec2(bar_w, bar_h),
                            );
                            ui.painter().add(
                                theme::SHADOW_FLOATING.as_shape(bar_rect, CornerRadius::same(12)),
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                                show_media_transport_bar(
                                    ui,
                                    inspector,
                                    action,
                                    &mut self.last_seek_time,
                                    &mut self.media_scrub_pos,
                                    TransportBarOpts {
                                        seek_step_secs: self.seek_step_secs,
                                        is_audio,
                                        wide: true,
                                    },
                                );
                            });
                        } else if is_3d {
                            let cap_w = (bg_rect.width() - 48.0).clamp(420.0, 488.0);
                            let cap_h = 38.0_f32;
                            let cap_rect = Rect::from_center_size(
                                pos2(bg_rect.center().x, bg_rect.bottom() - 36.0),
                                vec2(cap_w, cap_h),
                            );
                            ui.painter().add(
                                theme::SHADOW_FLOATING.as_shape(cap_rect, CornerRadius::same(11)),
                            );
                            theme::paint_glass_card(
                                ui.painter(),
                                cap_rect,
                                11,
                                theme::BG_GLASS_CARD,
                                theme::BORDER_STRONG,
                            );
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(cap_rect.shrink2(vec2(10.0, 0.0)))
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.set_min_height(cap_h);
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    for (idx, label) in [
                                        (0u8, "默认"),
                                        (1, "顶视"),
                                        (2, "前视"),
                                        (3, "左视"),
                                        (4, "右视"),
                                    ] {
                                        if segmented_item(ui, label, false).clicked() {
                                            action.camera_preset_3d = Some(idx);
                                        }
                                    }
                                    theme::v_divider(ui, 16.0);
                                    for (idx, label) in
                                        [(0u8, "黏土灰"), (1, "金属银"), (2, "暖陶土")]
                                    {
                                        if segmented_item(ui, label, inspector.matcap_preset == idx)
                                            .clicked()
                                        {
                                            action.matcap_preset_3d = Some(idx);
                                        }
                                    }
                                    theme::v_divider(ui, 16.0);
                                    if icon_button_sized(
                                        ui,
                                        Icon::Grid,
                                        vec2(26.0, 26.0),
                                        13.0,
                                        inspector.show_grid_3d,
                                        false,
                                        "显示/隐藏 3D 地面参考网格与 RGB 坐标轴",
                                    )
                                    .clicked()
                                    {
                                        action.toggle_grid_3d = true;
                                    }
                                    if icon_button_sized(
                                        ui,
                                        Icon::Wireframe,
                                        vec2(26.0, 26.0),
                                        13.5,
                                        inspector.wireframe_3d,
                                        false,
                                        "叠加模型三角网格线框",
                                    )
                                    .clicked()
                                    {
                                        action.toggle_wireframe_3d = true;
                                    }
                                },
                            );
                        } else if is_pdf {
                            let total = inspector.pdf_total_pages.max(1);
                            let cur = inspector.pdf_page.min(total - 1);
                            let label = format!("第 {} / {} 页", cur + 1, total);
                            let cap_rect = Rect::from_center_size(
                                pos2(bg_rect.center().x, bg_rect.bottom() - 34.0),
                                vec2(182.0, 36.0),
                            );
                            ui.painter().add(
                                theme::SHADOW_FLOATING.as_shape(cap_rect, CornerRadius::same(18)),
                            );
                            theme::paint_glass_card(
                                ui.painter(),
                                cap_rect,
                                18,
                                theme::BG_GLASS_CARD,
                                theme::BORDER_STRONG,
                            );
                            let prev_r = Rect::from_center_size(
                                pos2(cap_rect.left() + 20.0, cap_rect.center().y),
                                vec2(26.0, 26.0),
                            );
                            let next_r = Rect::from_center_size(
                                pos2(cap_rect.right() - 20.0, cap_rect.center().y),
                                vec2(26.0, 26.0),
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(prev_r), |ui| {
                                ui.add_enabled_ui(cur > 0, |ui| {
                                    if icon_button_round(
                                        ui,
                                        Icon::Back,
                                        26.0,
                                        11.5,
                                        false,
                                        false,
                                        "上一页（←）",
                                    )
                                    .clicked()
                                    {
                                        action.seek_pdf_page = Some(cur.saturating_sub(1));
                                    }
                                });
                            });
                            ui.painter().text(
                                cap_rect.center(),
                                Align2::CENTER_CENTER,
                                label,
                                FontId::monospace(11.5),
                                theme::TEXT_PRIMARY,
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(next_r), |ui| {
                                ui.add_enabled_ui(cur + 1 < total, |ui| {
                                    if icon_button_round(
                                        ui,
                                        Icon::Forward,
                                        26.0,
                                        11.5,
                                        false,
                                        false,
                                        "下一页（→）",
                                    )
                                    .clicked()
                                    {
                                        action.seek_pdf_page = Some(cur + 1);
                                    }
                                });
                            });
                        }

                        // 左右边缘悬浮圆形切素材箭头（当前目录 > 1 项）
                        if nav_ids.len() > 1 {
                            let cy = bg_rect.center().y;
                            let arrow_d = 42.0_f32;
                            let prev_rect = Rect::from_center_size(
                                pos2(bg_rect.left() + 32.0, cy),
                                Vec2::splat(arrow_d),
                            );
                            let next_rect = Rect::from_center_size(
                                pos2(bg_rect.right() - 32.0, cy),
                                Vec2::splat(arrow_d),
                            );
                            if paint_fs_nav_arrow(
                                ui,
                                prev_rect,
                                "fs-nav-prev",
                                Icon::Back,
                                if is_playable || is_pdf {
                                    "上一个素材（[ / PageUp）"
                                } else {
                                    "上一个素材（←）"
                                },
                            )
                            .clicked()
                            {
                                self.step_selection(nav_ids, -1, action);
                            }
                            if paint_fs_nav_arrow(
                                ui,
                                next_rect,
                                "fs-nav-next",
                                Icon::Forward,
                                if is_playable || is_pdf {
                                    "下一个素材（] / PageDown）"
                                } else {
                                    "下一个素材（→）"
                                },
                            )
                            .clicked()
                            {
                                self.step_selection(nav_ids, 1, action);
                            }
                        }

                        // 顶部悬浮信息与按钮行（固定行高 36.0，严格中轴垂直居中）
                        let row_h = 36.0_f32;
                        let header_inner = Rect::from_center_size(
                            pos2(bg_rect.center().x, bg_rect.top() + 26.0),
                            vec2((bg_rect.width() - 32.0).max(200.0), row_h),
                        );
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(header_inner)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            |ui| {
                                ui.set_min_height(row_h);
                                ui.spacing_mut().item_spacing.x = 8.0;

                                let (dot_col, badge_bg) = theme::kind_accent(item.kind);
                                let (dot_r, _) =
                                    ui.allocate_exact_size(vec2(10.0, row_h), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 4.5, badge_bg);
                                ui.painter().circle_filled(dot_r.center(), 2.8, dot_col);

                                let name_text = truncate_name(&item.name, 58);
                                let name_font = FontId::proportional(13.0);
                                let name_g = ui.painter().layout_no_wrap(
                                    name_text.clone(),
                                    name_font.clone(),
                                    theme::TEXT_PRIMARY,
                                );
                                let (name_r, _) = ui.allocate_exact_size(
                                    vec2(name_g.size().x, row_h),
                                    Sense::hover(),
                                );
                                ui.painter().text(
                                    pos2(name_r.left(), name_r.center().y),
                                    Align2::LEFT_CENTER,
                                    name_text,
                                    name_font,
                                    theme::TEXT_PRIMARY,
                                );

                                if let Some((idx, total)) = cur_pos {
                                    let idx_text = format!("{idx} / {total}");
                                    let idx_font = FontId::monospace(11.0);
                                    let idx_g = ui.painter().layout_no_wrap(
                                        idx_text.clone(),
                                        idx_font.clone(),
                                        theme::TEXT_MUTED,
                                    );
                                    let (idx_r, _) = ui.allocate_exact_size(
                                        vec2(idx_g.size().x, row_h),
                                        Sense::hover(),
                                    );
                                    ui.painter().text(
                                        idx_r.center(),
                                        Align2::CENTER_CENTER,
                                        idx_text,
                                        idx_font,
                                        theme::TEXT_MUTED,
                                    );
                                }

                                theme::status_badge(
                                    ui,
                                    kind_short_label(item.kind),
                                    dot_col,
                                    badge_bg,
                                );

                                let meta_text = inspector
                                    .info_line
                                    .clone()
                                    .unwrap_or_else(|| format_bytes(item.byte_size));
                                let meta_font = if inspector.info_line.is_some() {
                                    FontId::proportional(11.0)
                                } else {
                                    FontId::monospace(11.0)
                                };
                                let meta_g = ui.painter().layout_no_wrap(
                                    meta_text.clone(),
                                    meta_font.clone(),
                                    theme::TEXT_SECONDARY,
                                );
                                let (meta_r, _) = ui.allocate_exact_size(
                                    vec2(meta_g.size().x, row_h),
                                    Sense::hover(),
                                );
                                ui.painter().text(
                                    pos2(meta_r.left(), meta_r.center().y),
                                    Align2::LEFT_CENTER,
                                    meta_text,
                                    meta_font,
                                    theme::TEXT_SECONDARY,
                                );

                                let right_w = ui.available_width().max(0.0);
                                ui.allocate_ui_with_layout(
                                    vec2(right_w, row_h),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_height(row_h);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if icon_button_round(
                                            ui,
                                            Icon::WinClose,
                                            28.0,
                                            11.5,
                                            false,
                                            true,
                                            "退出全屏预览（Esc）",
                                        )
                                        .clicked()
                                        {
                                            self.set_fullscreen(false, action);
                                        }
                                        if icon_button_round(
                                            ui,
                                            if inspector.os_fullscreen {
                                                Icon::ExitFullscreen
                                            } else {
                                                Icon::Fullscreen
                                            },
                                            28.0,
                                            13.0,
                                            inspector.os_fullscreen,
                                            false,
                                            "切换显示器真全屏（F11）",
                                        )
                                        .clicked()
                                        {
                                            action.toggle_os_fullscreen = true;
                                        }
                                        if !is_audio {
                                            let btn_label = if is_image {
                                                "加入参考板"
                                            } else {
                                                "截取入板"
                                            };
                                            if studio_icon_button(
                                                ui,
                                                Icon::SendToBoard,
                                                btn_label,
                                                vec2(106.0, 28.0),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                if is_image {
                                                    action.add_to_board =
                                                        Some((item.asset_id, false));
                                                } else {
                                                    action.capture_preview_to_board = Some(false);
                                                }
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }
            });
    }

    fn show_inspector(
        &mut self,
        ui: &mut egui::Ui,
        item: &BrowseMedia,
        inspector: &InspectorPreview,
        action: &mut BrowseViewAction,
    ) {
        let is_rich = matches!(
            item.kind,
            AssetKind::Model3D | AssetKind::Video | AssetKind::Audio | AssetKind::Pdf
        );
        let panel_id = if self.inspector_expanded {
            "refcanvas-browse-inspector-wide"
        } else {
            "refcanvas-browse-inspector-normal"
        };
        let default_w = if self.inspector_expanded {
            760.0
        } else if is_rich {
            420.0
        } else {
            320.0
        };

        let frame = egui::Frame::NONE
            .fill(theme::BG_SIDEBAR)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::same(14));

        let panel_resp = egui::Panel::right(panel_id)
            .default_size(default_w)
            .min_size(276.0)
            .max_size(1100.0)
            .resizable(true)
            .frame(frame)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;

                // 顶部标题行：语义圆点 + 简洁标题 + 矢量图标按钮（固定行高严格居中）
                let hdr_h = 24.0_f32;
                let hdr_w = ui.available_width().max(120.0);
                ui.allocate_ui_with_layout(
                    vec2(hdr_w, hdr_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_height(hdr_h);
                        let heading = match item.kind {
                            AssetKind::Model3D => "3D 实时预览",
                            AssetKind::Video => "视频播放器",
                            AssetKind::Audio => "音频播放器",
                            AssetKind::Pdf => "PDF 文档预览",
                            AssetKind::ExrHdr => "HDR 预览",
                            _ => "预览详情",
                        };
                        let (dot_col, dot_bg) = theme::kind_accent(item.kind);
                        let (dot_r, _) = ui.allocate_exact_size(vec2(10.0, hdr_h), Sense::hover());
                        ui.painter().circle_filled(dot_r.center(), 4.5, dot_bg);
                        ui.painter().circle_filled(dot_r.center(), 2.8, dot_col);
                        let head_font = FontId::proportional(12.5);
                        let head_g = ui.painter().layout_no_wrap(
                            heading.to_string(),
                            head_font.clone(),
                            theme::TEXT_PRIMARY,
                        );
                        let (head_r, _) =
                            ui.allocate_exact_size(vec2(head_g.size().x, hdr_h), Sense::hover());
                        ui.painter().text(
                            pos2(head_r.left(), head_r.center().y),
                            Align2::LEFT_CENTER,
                            heading,
                            head_font,
                            theme::TEXT_PRIMARY,
                        );
                        let right_w = ui.available_width().max(0.0);
                        ui.allocate_ui_with_layout(
                            vec2(right_w, hdr_h),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.set_min_height(hdr_h);
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if icon_button_sized(
                                    ui,
                                    Icon::WinClose,
                                    vec2(24.0, 24.0),
                                    11.5,
                                    false,
                                    true,
                                    "关闭详情",
                                )
                                .clicked()
                                {
                                    self.selected = None;
                                    self.media_scrub_pos = None;
                                    self.set_fullscreen(false, action);
                                    action.stop_media = true;
                                }
                                if icon_button_sized(
                                    ui,
                                    Icon::Fullscreen,
                                    vec2(24.0, 24.0),
                                    13.0,
                                    self.quick_look_open,
                                    false,
                                    "全屏预览（Space）",
                                )
                                .clicked()
                                {
                                    let next = !self.quick_look_open;
                                    self.set_fullscreen(next, action);
                                }
                            },
                        );
                    },
                );

                egui::ScrollArea::vertical()
                    .id_salt("refcanvas-browse-inspector-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;

                        // 预览舞台（3D 支持左键拖拽旋转 + 滚轮缩放，音视频点击播放/暂停）
                        let stage_w = ui.available_width().max(180.0);
                        let stage_h = if item.kind == AssetKind::Model3D {
                            (stage_w * 0.78).clamp(240.0, 520.0)
                        } else if item.kind == AssetKind::Audio {
                            192.0
                        } else {
                            (stage_w * 0.72).clamp(180.0, 420.0)
                        };
                        let sense = if item.kind == AssetKind::Model3D {
                            Sense::click_and_drag()
                        } else if matches!(item.kind, AssetKind::Video | AssetKind::Audio) {
                            Sense::click()
                        } else {
                            Sense::hover()
                        };
                        let (stage_rect, stage_resp) =
                            ui.allocate_exact_size(vec2(stage_w, stage_h), sense);
                        let stage_resp = if matches!(item.kind, AssetKind::Video | AssetKind::Audio)
                        {
                            stage_resp.on_hover_cursor(CursorIcon::PointingHand)
                        } else if item.kind == AssetKind::Model3D {
                            stage_resp.on_hover_cursor(CursorIcon::Grab)
                        } else {
                            stage_resp
                        };

                        ui.painter().rect_filled(
                            stage_rect,
                            CornerRadius::same(12),
                            theme::BG_CANVAS,
                        );
                        ui.painter().rect_stroke(
                            stage_rect,
                            CornerRadius::same(12),
                            Stroke::new(1.0, theme::BORDER_STRONG),
                            StrokeKind::Inside,
                        );

                        if item.kind == AssetKind::Audio {
                            paint_audio_stage(ui, stage_rect, &item.name, inspector, false);
                        } else {
                            let (preview_tex, preview_size) = if let Some(tex) = inspector.texture {
                                (Some(tex), inspector.texture_size)
                            } else {
                                (item.thumbnail, item.thumbnail_size)
                            };
                            if let Some(tex) = preview_tex {
                                let img_rect =
                                    fit_rect_aspect(stage_rect.shrink(5.0), preview_size);
                                ui.painter().image(
                                    tex,
                                    img_rect,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            } else {
                                let placeholder = inspector
                                    .status_hint
                                    .as_deref()
                                    .unwrap_or_else(|| kind_short_label(item.kind));
                                paint_stage_placeholder(ui, stage_rect, item.kind, placeholder);
                            }
                            if item.kind == AssetKind::Video && !inspector.media_playing {
                                paint_video_play_overlay(ui.painter(), stage_rect.center(), 48.0);
                            }
                        }

                        if matches!(item.kind, AssetKind::Video | AssetKind::Audio)
                            && stage_resp.clicked()
                        {
                            action.toggle_media_play = true;
                        }

                        // 3D 交互手势与分段控制条
                        if item.kind == AssetKind::Model3D {
                            if stage_resp.dragged() {
                                let d = stage_resp.drag_delta();
                                if d.x.abs() > 0.01 || d.y.abs() > 0.01 {
                                    action.orbit_3d = Some([d.x, d.y]);
                                }
                            }
                            if stage_resp.hovered() {
                                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                                if scroll.abs() > 0.5 {
                                    action.zoom_3d = Some(if scroll > 0.0 { 0.88 } else { 1.14 });
                                }
                            }
                            // 左下角毛玻璃微提示胶囊
                            let hint_text = "左键拖拽旋转 · 滚轮缩放";
                            let hint_font = FontId::proportional(10.0);
                            let hint_g = ui.painter().layout_no_wrap(
                                hint_text.to_string(),
                                hint_font.clone(),
                                theme::TEXT_SECONDARY,
                            );
                            let hint_rect = Rect::from_min_size(
                                pos2(stage_rect.left() + 8.0, stage_rect.bottom() - 26.0),
                                vec2(hint_g.size().x + 12.0, 18.0),
                            );
                            ui.painter().rect_filled(
                                hint_rect,
                                CornerRadius::same(6),
                                Color32::from_rgba_unmultiplied(14, 15, 18, 200),
                            );
                            ui.painter().rect_stroke(
                                hint_rect,
                                CornerRadius::same(6),
                                Stroke::new(1.0, theme::HAIRLINE),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                hint_rect.center(),
                                Align2::CENTER_CENTER,
                                hint_text,
                                hint_font,
                                theme::TEXT_SECONDARY,
                            );

                            // 5 个相机机位预设（统一 BG_TRACK 分段胶囊条）
                            segmented_bar(ui, |ui| {
                                for (idx, label) in [
                                    (0u8, "默认"),
                                    (1, "顶视"),
                                    (2, "前视"),
                                    (3, "左视"),
                                    (4, "右视"),
                                ] {
                                    if segmented_item(ui, label, false).clicked() {
                                        action.camera_preset_3d = Some(idx);
                                    }
                                }
                            });

                            // 3 套材质球分段条 + 网格/线框纯矢量切换按钮（固定行高居中）
                            let mat_row_h = 30.0_f32;
                            let mat_row_w = ui.available_width().max(160.0);
                            ui.allocate_ui_with_layout(
                                vec2(mat_row_w, mat_row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_height(mat_row_h);
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    segmented_bar(ui, |ui| {
                                        for (idx, label) in
                                            [(0u8, "黏土灰"), (1, "金属银"), (2, "暖陶土")]
                                        {
                                            if segmented_item(
                                                ui,
                                                label,
                                                inspector.matcap_preset == idx,
                                            )
                                            .clicked()
                                            {
                                                action.matcap_preset_3d = Some(idx);
                                            }
                                        }
                                    });
                                    let right_w = ui.available_width().max(0.0);
                                    ui.allocate_ui_with_layout(
                                        vec2(right_w, mat_row_h),
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_height(mat_row_h);
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            if icon_button_sized(
                                                ui,
                                                Icon::Wireframe,
                                                vec2(26.0, 26.0),
                                                13.5,
                                                inspector.wireframe_3d,
                                                false,
                                                "叠加模型三角网格线框",
                                            )
                                            .clicked()
                                            {
                                                action.toggle_wireframe_3d = true;
                                            }
                                            if icon_button_sized(
                                                ui,
                                                Icon::Grid,
                                                vec2(26.0, 26.0),
                                                13.0,
                                                inspector.show_grid_3d,
                                                false,
                                                "显示/隐藏 3D 地面参考网格与 RGB 坐标轴",
                                            )
                                            .clicked()
                                            {
                                                action.toggle_grid_3d = true;
                                            }
                                        },
                                    );
                                },
                            );
                        }

                        // 应用内音视频播放控制条（毛玻璃卡片 + 零 Emoji 矢量控制）
                        if matches!(item.kind, AssetKind::Video | AssetKind::Audio) {
                            show_media_transport_bar(
                                ui,
                                inspector,
                                action,
                                &mut self.last_seek_time,
                                &mut self.media_scrub_pos,
                                TransportBarOpts {
                                    seek_step_secs: self.seek_step_secs,
                                    is_audio: item.kind == AssetKind::Audio,
                                    wide: false,
                                },
                            );
                        }

                        // PDF 紧凑翻页胶囊条
                        if item.kind == AssetKind::Pdf {
                            let total = inspector.pdf_total_pages.max(1);
                            let cur = inspector.pdf_page.min(total - 1);
                            ui.vertical_centered(|ui| {
                                segmented_bar(ui, |ui| {
                                    ui.add_enabled_ui(cur > 0, |ui| {
                                        if icon_button_sized(
                                            ui,
                                            Icon::Back,
                                            vec2(24.0, 22.0),
                                            11.0,
                                            false,
                                            false,
                                            "上一页",
                                        )
                                        .clicked()
                                        {
                                            action.seek_pdf_page = Some(cur.saturating_sub(1));
                                        }
                                    });
                                    ui.add_space(6.0);
                                    let page_text = format!("{} / {}", cur + 1, total);
                                    let page_font = FontId::monospace(11.5);
                                    let page_g = ui.painter().layout_no_wrap(
                                        page_text.clone(),
                                        page_font.clone(),
                                        theme::TEXT_PRIMARY,
                                    );
                                    let (page_r, _) = ui.allocate_exact_size(
                                        vec2(page_g.size().x + 2.0, 22.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().text(
                                        page_r.center(),
                                        Align2::CENTER_CENTER,
                                        page_text,
                                        page_font,
                                        theme::TEXT_PRIMARY,
                                    );
                                    ui.add_space(6.0);
                                    ui.add_enabled_ui(cur + 1 < total, |ui| {
                                        if icon_button_sized(
                                            ui,
                                            Icon::Forward,
                                            vec2(24.0, 22.0),
                                            11.0,
                                            false,
                                            false,
                                            "下一页",
                                        )
                                        .clicked()
                                        {
                                            action.seek_pdf_page = Some(cur + 1);
                                        }
                                    });
                                });
                            });
                        }

                        // 结构化元数据分组卡片
                        let (badge_fg, badge_bg) = theme::kind_accent(item.kind);
                        let meta_resp = egui::Frame::NONE
                            .fill(theme::BG_SURFACE)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&item.name)
                                            .size(13.0)
                                            .strong()
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    theme::status_badge(
                                        ui,
                                        kind_short_label(item.kind),
                                        badge_fg,
                                        badge_bg,
                                    );
                                    ui.label(
                                        egui::RichText::new(format_bytes(item.byte_size))
                                            .monospace()
                                            .size(11.0)
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                    if let Some(info) = inspector.info_line.as_deref() {
                                        ui.label(
                                            egui::RichText::new("·")
                                                .size(11.0)
                                                .color(theme::TEXT_MUTED),
                                        );
                                        ui.label(
                                            egui::RichText::new(info)
                                                .size(11.0)
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                    }
                                });
                                if let Some(hint) = inspector.status_hint.as_deref() {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(hint)
                                                .size(11.0)
                                                .color(theme::AMBER),
                                        )
                                        .wrap(),
                                    );
                                }
                                theme::h_divider(ui);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(item.path.to_string_lossy().as_ref())
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                    )
                                    .wrap(),
                                );
                            });
                        paint_top_specular(ui.painter(), meta_resp.response.rect, 10.0);

                        // 操作按钮组：主 Emerald 按钮 + 下方对称双次级图标按钮
                        let full_w = ui.available_width().max(160.0);
                        if item.kind == AssetKind::Audio {
                            let half_w = ((full_w - 8.0) * 0.5).max(80.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if studio_icon_button(
                                    ui,
                                    Icon::ExternalLink,
                                    "定位文件",
                                    vec2(half_w, 32.0),
                                    false,
                                )
                                .on_hover_text("在系统文件资源管理器中定位")
                                .clicked()
                                {
                                    action.reveal_in_explorer = Some(item.path.clone());
                                }
                                if studio_icon_button(
                                    ui,
                                    Icon::Copy,
                                    "复制路径",
                                    vec2(half_w, 32.0),
                                    false,
                                )
                                .clicked()
                                {
                                    action.copy_path = Some(item.path.clone());
                                }
                            });
                        } else {
                            let (primary_label, secondary_label) = match item.kind {
                                AssetKind::Model3D => ("截取当前视角加入参考板", "截取并前往"),
                                AssetKind::Video => ("截取当前帧加入参考板", "截取并前往"),
                                AssetKind::Pdf => ("将当前页加入参考板", "加入并前往"),
                                _ => ("添加到当前参考板", "添加并前往"),
                            };
                            if studio_icon_button(
                                ui,
                                Icon::SendToBoard,
                                primary_label,
                                vec2(full_w, 34.0),
                                true,
                            )
                            .clicked()
                            {
                                if is_rich {
                                    action.capture_preview_to_board = Some(false);
                                } else {
                                    action.add_to_board = Some((item.asset_id, false));
                                }
                            }

                            let half_w = ((full_w - 8.0) * 0.5).max(80.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if studio_icon_button(
                                    ui,
                                    Icon::ExternalLink,
                                    secondary_label,
                                    vec2(half_w, 30.0),
                                    false,
                                )
                                .clicked()
                                {
                                    if is_rich {
                                        action.capture_preview_to_board = Some(true);
                                    } else {
                                        action.add_to_board = Some((item.asset_id, true));
                                    }
                                }
                                if studio_icon_button(
                                    ui,
                                    Icon::Copy,
                                    "复制路径",
                                    vec2(half_w, 30.0),
                                    false,
                                )
                                .clicked()
                                {
                                    action.copy_path = Some(item.path.clone());
                                }
                            });
                        }

                        // OLE 原生拖出按钮（按住左键直接拖入 PS / Blender / 资源管理器）
                        let drag_resp = studio_drag_button(
                            ui,
                            Icon::ExternalLink,
                            "拖到外部软件（PS / Blender）",
                            vec2(full_w, 30.0),
                        )
                        .on_hover_text("按住鼠标左键直接将磁盘源文件拖到 PS / Blender / 桌面");
                        if drag_resp.drag_started() {
                            self.ole_drag_fired = true;
                            action.drag_out_file = Some(item.path.clone());
                        }
                    });
            });

        theme::paint_panel_edge(
            ui.painter(),
            panel_resp.response.rect,
            theme::PanelEdge::Left,
        );
    }

    fn show_gallery(
        &mut self,
        ui: &mut egui::Ui,
        data: &BrowseViewData,
        action: &mut BrowseViewAction,
    ) {
        let query_lower = self.query.trim().to_ascii_lowercase();

        let mut filtered_folders: Vec<&BrowseFolder> = data
            .folders
            .iter()
            .filter(|f| {
                query_lower.is_empty() || f.name.to_ascii_lowercase().contains(&query_lower)
            })
            .collect();
        filtered_folders.sort_by(|a, b| {
            let ord = a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase());
            if self.sort_desc { ord.reverse() } else { ord }
        });

        let mut filtered_media: Vec<&BrowseMedia> = data
            .media
            .iter()
            .filter(|m| {
                let kind_ok = self.kind_filter.is_none_or(|k| m.kind == k);
                let query_ok =
                    query_lower.is_empty() || m.name.to_ascii_lowercase().contains(&query_lower);
                kind_ok && query_ok
            })
            .collect();
        sort_media_refs(&mut filtered_media, self.sort_by, self.sort_desc);

        let frame = egui::Frame::NONE
            .fill(theme::BG_CANVAS)
            .inner_margin(Margin::symmetric(20, 12));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            // 顶部紧凑 Apple 分段/胶囊筛选栏 + 排序控制组 + 右侧等宽计数（固定行高居中）
            let filter_h = 30.0_f32;
            let filter_w = ui.available_width().max(200.0);
            ui.allocate_ui_with_layout(
                vec2(filter_w, filter_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(filter_h);
                    segmented_bar(ui, |ui| {
                        for (opt, label) in [
                            (None, "全部"),
                            (Some(AssetKind::Image), "图片"),
                            (Some(AssetKind::ExrHdr), "EXR/HDR"),
                            (Some(AssetKind::Video), "视频"),
                            (Some(AssetKind::Audio), "音频"),
                            (Some(AssetKind::Model3D), "3D"),
                            (Some(AssetKind::Pdf), "PDF"),
                        ] {
                            let active = self.kind_filter == opt;
                            if segmented_item(ui, label, active).clicked() {
                                self.kind_filter = opt;
                            }
                        }
                    });
                    ui.add_space(10.0);
                    segmented_bar(ui, |ui| {
                        for (key, label) in [
                            (BrowseSortBy::Name, "名称"),
                            (BrowseSortBy::Modified, "时间"),
                            (BrowseSortBy::Size, "大小"),
                        ] {
                            let active = self.sort_by == key;
                            if segmented_item(ui, label, active).clicked() {
                                if active {
                                    self.sort_desc = !self.sort_desc;
                                } else {
                                    self.sort_by = key;
                                    self.sort_desc =
                                        matches!(key, BrowseSortBy::Modified | BrowseSortBy::Size);
                                }
                            }
                        }
                        let dir_icon = if self.sort_desc {
                            Icon::ChevronDown
                        } else {
                            Icon::Up
                        };
                        let dir_tip = if self.sort_desc {
                            "当前降序，点击切换为升序"
                        } else {
                            "当前升序，点击切换为降序"
                        };
                        if icon_button_sized(
                            ui,
                            dir_icon,
                            vec2(22.0, 22.0),
                            11.0,
                            false,
                            false,
                            dir_tip,
                        )
                        .clicked()
                        {
                            self.sort_desc = !self.sort_desc;
                        }
                    });
                    let right_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(right_w, filter_h),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(filter_h);
                            let count_text = format!(
                                "{} 文件夹 · {} 项",
                                filtered_folders.len(),
                                filtered_media.len()
                            );
                            let count_font = FontId::monospace(11.0);
                            let count_g = ui.painter().layout_no_wrap(
                                count_text.clone(),
                                count_font.clone(),
                                theme::TEXT_MUTED,
                            );
                            let (count_r, _) = ui.allocate_exact_size(
                                vec2(count_g.size().x, filter_h),
                                Sense::hover(),
                            );
                            ui.painter().text(
                                pos2(count_r.right(), count_r.center().y),
                                Align2::RIGHT_CENTER,
                                count_text,
                                count_font,
                                theme::TEXT_MUTED,
                            );
                        },
                    );
                },
            );

            ui.add_space(14.0);

            if filtered_folders.is_empty() && filtered_media.is_empty() {
                ui.add_space(80.0);
                ui.vertical_centered(|ui| {
                    let (badge_rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                    theme::paint_glass_card(
                        ui.painter(),
                        badge_rect,
                        14,
                        theme::BG_SURFACE,
                        theme::BORDER_SUBTLE,
                    );
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_rect.center(), vec2(26.0, 26.0)),
                        Icon::Folder,
                        theme::TEXT_MUTED,
                    );
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("当前目录没有可展示的项目")
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("在左侧点击任意磁盘或常用目录浏览，或直接拖入文件夹")
                            .size(12.0)
                            .color(theme::TEXT_MUTED),
                    );
                });
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("refcanvas-browse-gallery-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let avail_w = ui.available_width().max(240.0);

                    if !filtered_folders.is_empty() {
                        ui.label(
                            egui::RichText::new("文件夹")
                                .size(11.0)
                                .strong()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(7.0);

                        let gap = 10.0_f32;
                        let folder_min_w = 176.0_f32;
                        let cols =
                            (((avail_w + gap) / (folder_min_w + gap)).floor() as usize).max(1);
                        let card_w =
                            (avail_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32);

                        for row in filtered_folders.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for folder in row {
                                    let f_resp = folder_tile(ui, &folder.name, card_w);
                                    if f_resp.clicked() {
                                        self.selected = None;
                                        self.media_scrub_pos = None;
                                        action.stop_media = true;
                                        action.open_dir = Some(folder.path.clone());
                                    }
                                    f_resp.context_menu(|ui| {
                                        if ui.button("打开文件夹").clicked() {
                                            self.selected = None;
                                            self.media_scrub_pos = None;
                                            action.stop_media = true;
                                            action.open_dir = Some(folder.path.clone());
                                            ui.close();
                                        }
                                        if ui.button("重命名（F2）").clicked() {
                                            self.rename_prompt =
                                                Some((folder.path.clone(), folder.name.clone()));
                                            self.prompt_needs_focus = true;
                                            ui.close();
                                        }
                                        if ui.button("在资源管理器中显示").clicked() {
                                            action.reveal_in_explorer = Some(folder.path.clone());
                                            ui.close();
                                        }
                                        if ui.button("复制完整路径").clicked() {
                                            action.copy_path = Some(folder.path.clone());
                                            ui.close();
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        ui.add_space(12.0);
                    }

                    if !filtered_media.is_empty() {
                        ui.label(
                            egui::RichText::new("媒体素材")
                                .size(11.0)
                                .strong()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(9.0);

                        let gap = 16.0_f32;
                        let target_w = self.thumb_size.clamp(110.0, 260.0);
                        let cols = (((avail_w + gap) / (target_w + gap)).floor() as usize).max(1);
                        let card_w =
                            (avail_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32);
                        let card_h = (card_w * 0.78).round() + 26.0;

                        for row in filtered_media.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for item in row {
                                    let is_selected = self.selected == Some(item.asset_id);
                                    let (rect, resp) = ui
                                        .allocate_exact_size(
                                            vec2(card_w, card_h),
                                            Sense::click_and_drag(),
                                        )
                                        .tap_cursor();

                                    if item.thumbnail.is_none()
                                        && ui.is_rect_visible(rect)
                                        && action.request_thumbnails.len() < 16
                                    {
                                        action.request_thumbnails.push(item.asset_id);
                                    }

                                    let quick_add =
                                        paint_media_card(ui, rect, &resp, item, is_selected);
                                    let shift_drag_out = resp.dragged()
                                        && !self.ole_drag_fired
                                        && ui.input(|i| {
                                            i.modifiers.shift
                                                && i.pointer
                                                    .press_origin()
                                                    .zip(i.pointer.interact_pos())
                                                    .is_some_and(|(o, p)| o.distance(p) >= 8.0)
                                        });
                                    if shift_drag_out {
                                        self.ole_drag_fired = true;
                                        action.drag_out_file = Some(item.path.clone());
                                    } else if quick_add {
                                        if matches!(item.kind, AssetKind::Image | AssetKind::ExrHdr)
                                        {
                                            action.add_to_board = Some((item.asset_id, false));
                                        } else {
                                            if self.selected != Some(item.asset_id) {
                                                self.media_scrub_pos = None;
                                                self.reset_fs_view();
                                            }
                                            self.selected = Some(item.asset_id);
                                            action.selected_changed = Some(item.asset_id);
                                        }
                                    } else if resp.double_clicked() {
                                        if self.selected != Some(item.asset_id) {
                                            self.media_scrub_pos = None;
                                            self.reset_fs_view();
                                        }
                                        self.selected = Some(item.asset_id);
                                        action.selected_changed = Some(item.asset_id);
                                        if matches!(item.kind, AssetKind::Image | AssetKind::ExrHdr)
                                        {
                                            action.add_to_board = Some((item.asset_id, false));
                                        }
                                    } else if resp.clicked() && self.selected != Some(item.asset_id)
                                    {
                                        self.selected = Some(item.asset_id);
                                        self.media_scrub_pos = None;
                                        self.reset_fs_view();
                                        action.selected_changed = Some(item.asset_id);
                                    }
                                    let resp =
                                        resp.on_hover_text("Shift+拖拽可直接拖出源文件到外部软件");
                                    resp.context_menu(|ui| {
                                        if matches!(item.kind, AssetKind::Image | AssetKind::ExrHdr)
                                        {
                                            if ui.button("添加到当前参考板").clicked() {
                                                action.add_to_board = Some((item.asset_id, false));
                                                ui.close();
                                            }
                                            if ui.button("添加并前往参考板").clicked() {
                                                action.add_to_board = Some((item.asset_id, true));
                                                ui.close();
                                            }
                                        }
                                        if ui.button("拖出到外部软件（PS / Blender）").clicked()
                                        {
                                            action.drag_out_file = Some(item.path.clone());
                                            ui.close();
                                        }
                                        if ui.button("重命名（F2）").clicked() {
                                            self.rename_prompt =
                                                Some((item.path.clone(), item.name.clone()));
                                            self.prompt_needs_focus = true;
                                            ui.close();
                                        }
                                        if ui.button("在资源管理器中显示").clicked() {
                                            action.reveal_in_explorer = Some(item.path.clone());
                                            ui.close();
                                        }
                                        if ui.button("复制完整路径").clicked() {
                                            action.copy_path = Some(item.path.clone());
                                            ui.close();
                                        }
                                        ui.separator();
                                        if ui
                                            .button(
                                                egui::RichText::new("移入系统回收站（Delete）")
                                                    .color(theme::DANGER),
                                            )
                                            .clicked()
                                        {
                                            action.trash_file = Some(item.path.clone());
                                            ui.close();
                                        }
                                    });
                                }
                            });
                            ui.add_space(gap);
                        }
                    }
                });
        });
    }

    fn show_trash_view(
        &mut self,
        ui: &mut egui::Ui,
        data: &BrowseViewData,
        action: &mut BrowseViewAction,
    ) {
        let frame = egui::Frame::NONE
            .fill(theme::BG_CANVAS)
            .inner_margin(Margin::symmetric(24, 20));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let trash_hdr_h = 30.0_f32;
            let trash_hdr_w = ui.available_width().max(200.0);
            ui.allocate_ui_with_layout(
                vec2(trash_hdr_w, trash_hdr_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(trash_hdr_h);
                    let (badge_rect, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(8), theme::DANGER_SOFT);
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_rect.center(), vec2(15.0, 15.0)),
                        Icon::Trash,
                        theme::DANGER,
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("回收站")
                            .size(16.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    if !data.trashed.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("{} 项", data.trashed.len()))
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    let right_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(right_w, trash_hdr_h),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(trash_hdr_h);
                            if !data.trashed.is_empty()
                                && ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("清空回收站")
                                                .size(12.0)
                                                .color(theme::DANGER),
                                        )
                                        .fill(theme::DANGER_SOFT)
                                        .stroke(Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(
                                                theme::DANGER.r(),
                                                theme::DANGER.g(),
                                                theme::DANGER.b(),
                                                72,
                                            ),
                                        ))
                                        .corner_radius(CornerRadius::same(7))
                                        .min_size(vec2(0.0, 26.0)),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .clicked()
                            {
                                action.empty_trash = true;
                            }
                        },
                    );
                },
            );
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(
                    "从参考板按 Delete 移除的条目会暂存于此，不会删除原始磁盘文件。",
                )
                .size(12.0)
                .color(theme::TEXT_MUTED),
            );
            ui.add_space(16.0);

            if data.trashed.is_empty() {
                ui.add_space(80.0);
                ui.vertical_centered(|ui| {
                    let (badge_rect, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
                    theme::paint_glass_card(
                        ui.painter(),
                        badge_rect,
                        16,
                        theme::BG_SURFACE,
                        theme::BORDER_SUBTLE,
                    );
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_rect.center(), vec2(28.0, 28.0)),
                        Icon::Trash,
                        theme::TEXT_MUTED,
                    );
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("回收站是空的")
                            .size(14.5)
                            .strong()
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("从参考板移除的图片记录会安全保留在这里供随时恢复")
                            .size(12.0)
                            .color(theme::TEXT_MUTED),
                    );
                });
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("refcanvas-trash-scroll")
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for entry in &data.trashed {
                        let row_resp = egui::Frame::NONE
                            .fill(theme::BG_SURFACE)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().interact_size.y = 36.0;
                                    let (ic_well, _) =
                                        ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                                    ui.painter().rect_filled(
                                        ic_well,
                                        CornerRadius::same(8),
                                        theme::BG_ELEVATED,
                                    );
                                    paint_icon(
                                        ui.painter(),
                                        Rect::from_center_size(ic_well.center(), vec2(15.0, 15.0)),
                                        Icon::Image,
                                        theme::TEXT_MUTED,
                                    );
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.label(
                                            egui::RichText::new(&entry.name)
                                                .size(13.0)
                                                .strong()
                                                .color(theme::TEXT_PRIMARY),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "来自 {} · {}",
                                                entry.from_board,
                                                entry.path.to_string_lossy()
                                            ))
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if studio_icon_button(
                                                ui,
                                                Icon::Restore,
                                                "恢复到参考板",
                                                vec2(114.0, 28.0),
                                                false,
                                            )
                                            .clicked()
                                            {
                                                action.restore_trash_index = Some(entry.index);
                                            }
                                        },
                                    );
                                });
                            });
                        paint_top_specular(ui.painter(), row_resp.response.rect, 10.0);
                    }
                });
        });
    }
}

trait ResponseCursorExt {
    fn tap_cursor(self) -> Self;
}

impl ResponseCursorExt for (Rect, egui::Response) {
    fn tap_cursor(self) -> Self {
        (self.0, self.1.on_hover_cursor(CursorIcon::PointingHand))
    }
}

/// 紧凑型圆角分段控制条容器（`BG_TRACK` 凹槽 + 1px `HAIRLINE`）。
fn segmented_bar(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(theme::BG_TRACK)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(3, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 22.0;
                ui.spacing_mut().item_spacing.x = 2.0;
                add_contents(ui);
            });
        });
}

/// 分段控制条内的轻量标签选项。
fn segmented_item(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), theme::TEXT_PRIMARY);
    let w = (galley.size().x + 16.0).max(34.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
    let hovered = resp.hovered();
    let cr = CornerRadius::same(6);

    if active {
        ui.painter().rect_filled(rect, cr, theme::EMERALD_SOFT);
        ui.painter().rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, theme::EMERALD_BORDER),
            StrokeKind::Inside,
        );
        paint_top_specular(ui.painter(), rect, 6.0);
    } else if hovered {
        ui.painter().rect_filled(rect, cr, theme::BG_HOVER);
    }

    let text_col = if active {
        theme::EMERALD_TEXT
    } else if hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, text_col);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// 绘制带有左对齐矢量图标的精致主/次级按钮。
fn studio_icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    size: Vec2,
    primary: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(if primary { 9 } else { 8 });

    let (fill, stroke, fg) = if primary {
        let base = if pressed {
            Color32::from_rgb(36, 178, 108)
        } else if hovered {
            Color32::from_rgb(58, 226, 144)
        } else {
            theme::EMERALD
        };
        (
            base,
            Color32::from_rgba_unmultiplied(255, 255, 255, 48),
            Color32::from_rgb(8, 22, 15),
        )
    } else {
        let base = if pressed {
            theme::BG_SURFACE
        } else if hovered {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        };
        (
            base,
            if hovered {
                theme::BORDER_HIGHLIGHT
            } else {
                theme::BORDER_STRONG
            },
            theme::TEXT_PRIMARY,
        )
    };

    ui.painter().rect_filled(rect, cr, fill);
    ui.painter()
        .rect_stroke(rect, cr, Stroke::new(1.0, stroke), StrokeKind::Inside);
    paint_top_specular(ui.painter(), rect, if primary { 9.0 } else { 8.0 });

    let font = FontId::proportional(if primary { 12.5 } else { 11.5 });
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg);
    let icon_sz = 13.0_f32;
    let gap = 6.0_f32;
    let total_w = icon_sz + gap + galley.size().x;
    let start_x = rect.center().x - total_w * 0.5;
    let icon_rect = Rect::from_center_size(
        pos2(start_x + icon_sz * 0.5, rect.center().y),
        vec2(icon_sz, icon_sz),
    );
    paint_icon(ui.painter(), icon_rect, icon, fg);
    ui.painter().text(
        pos2(start_x + icon_sz + gap, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// 按当前排序维度与方向排列媒体引用切片（名称作为稳定 tie-breaker）。
fn sort_media_refs(list: &mut [&BrowseMedia], sort_by: BrowseSortBy, sort_desc: bool) {
    list.sort_by(|a, b| {
        let primary = match sort_by {
            BrowseSortBy::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            BrowseSortBy::Modified => a.modified_secs.cmp(&b.modified_secs),
            BrowseSortBy::Size => a.byte_size.cmp(&b.byte_size),
        };
        let ord = primary.then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        if sort_desc { ord.reverse() } else { ord }
    });
}

/// 支持按住直接发起 Win32 OLE 拖拽的精致按钮（`Sense::drag()`）。
fn studio_drag_button(ui: &mut egui::Ui, icon: Icon, label: &str, size: Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::drag());
    let hovered = resp.hovered();
    let dragging = resp.dragged() || resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(8);

    let (fill, stroke, fg) = (
        if dragging {
            theme::EMERALD_SOFT
        } else if hovered {
            theme::BG_HOVER
        } else {
            theme::BG_ELEVATED
        },
        if dragging {
            theme::EMERALD_BORDER
        } else if hovered {
            theme::BORDER_HIGHLIGHT
        } else {
            theme::BORDER_STRONG
        },
        if dragging {
            theme::EMERALD_TEXT
        } else {
            theme::TEXT_PRIMARY
        },
    );

    ui.painter().rect_filled(rect, cr, fill);
    ui.painter()
        .rect_stroke(rect, cr, Stroke::new(1.0, stroke), StrokeKind::Inside);
    paint_top_specular(ui.painter(), rect, 8.0);

    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg);
    let icon_sz = 13.0_f32;
    let gap = 6.0_f32;
    let total_w = icon_sz + gap + galley.size().x;
    let start_x = rect.center().x - total_w * 0.5;
    let icon_rect = Rect::from_center_size(
        pos2(start_x + icon_sz * 0.5, rect.center().y),
        vec2(icon_sz, icon_sz),
    );
    paint_icon(ui.painter(), icon_rect, icon, fg);
    ui.painter().text(
        pos2(start_x + icon_sz + gap, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    resp.on_hover_cursor(if dragging {
        CursorIcon::Grabbing
    } else {
        CursorIcon::Grab
    })
}

#[inline]
fn paint_top_specular(painter: &egui::Painter, rect: Rect, radius: f32) {
    let inset = radius.max(4.0);
    if rect.width() > inset * 2.0 + 4.0 {
        let y = rect.top() + 1.0;
        painter.line_segment(
            [pos2(rect.left() + inset, y), pos2(rect.right() - inset, y)],
            Stroke::new(1.0, theme::GLASS_SPECULAR),
        );
    }
}

fn kind_vector_icon(kind: AssetKind) -> Icon {
    match kind {
        AssetKind::Image | AssetKind::ExrHdr | AssetKind::Sequence => Icon::Image,
        AssetKind::Video => Icon::Video,
        AssetKind::Audio => Icon::Audio,
        AssetKind::Model3D => Icon::Model3D,
        AssetKind::Pdf => Icon::Pdf,
        AssetKind::Note => Icon::Note,
    }
}

fn paint_stage_placeholder(ui: &mut egui::Ui, stage_rect: Rect, kind: AssetKind, msg: &str) {
    let (kind_fg, kind_bg) = theme::kind_accent(kind);
    let c = pos2(stage_rect.center().x, stage_rect.center().y - 16.0);
    let badge = Rect::from_center_size(c, vec2(52.0, 52.0));
    theme::paint_glass_card(
        ui.painter(),
        badge,
        14,
        kind_bg,
        Color32::from_rgba_unmultiplied(kind_fg.r(), kind_fg.g(), kind_fg.b(), 72),
    );
    paint_icon(
        ui.painter(),
        Rect::from_center_size(c, vec2(24.0, 24.0)),
        kind_vector_icon(kind),
        kind_fg,
    );
    let text_rect = Rect::from_min_max(
        pos2(stage_rect.left() + 20.0, badge.bottom() + 10.0),
        pos2(stage_rect.right() - 20.0, stage_rect.bottom() - 16.0),
    );
    if text_rect.height() > 14.0 {
        ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
            ui.vertical_centered(|ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(msg).size(12.0).color(theme::TEXT_MUTED))
                        .wrap(),
                );
            });
        });
    }
}

fn paint_video_play_overlay(painter: &egui::Painter, center: egui::Pos2, diameter: f32) {
    let r = diameter * 0.5;
    // 柔和下投影
    painter.circle_filled(
        pos2(center.x, center.y + 2.0),
        r,
        Color32::from_rgba_unmultiplied(0, 0, 0, 120),
    );
    // 毛玻璃圆盘
    painter.circle_filled(center, r, Color32::from_rgba_unmultiplied(18, 20, 26, 205));
    painter.circle_stroke(center, r, Stroke::new(1.2, theme::BORDER_HIGHLIGHT));
    // 纯矢量光学居中播放三角
    let ic_sz = (diameter * 0.36).max(14.0);
    let ic_rect =
        Rect::from_center_size(pos2(center.x + ic_sz * 0.08, center.y), vec2(ic_sz, ic_sz));
    paint_icon(painter, ic_rect, Icon::Play, Color32::WHITE);
}

fn folder_tile(ui: &mut egui::Ui, name: &str, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 42.0), Sense::click());
    let hovered = resp.hovered();
    let bg = if hovered {
        theme::BG_ELEVATED
    } else {
        theme::BG_SURFACE
    };
    let border = if hovered {
        theme::BORDER_HIGHLIGHT
    } else {
        theme::BORDER_SUBTLE
    };
    ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if hovered {
        paint_top_specular(ui.painter(), rect, 10.0);
    }

    // 暖金圆角图标底座
    let well_rect =
        Rect::from_center_size(pos2(rect.left() + 21.0, rect.center().y), vec2(26.0, 26.0));
    ui.painter()
        .rect_filled(well_rect, CornerRadius::same(7), theme::FOLDER_GOLD_SOFT);
    let icon_rect = Rect::from_center_size(well_rect.center(), vec2(15.0, 15.0));
    paint_icon(ui.painter(), icon_rect, Icon::Folder, theme::FOLDER_GOLD);

    let right_pad = if hovered { 24.0 } else { 12.0 };
    let text_clip = Rect::from_min_max(
        pos2(rect.left() + 42.0, rect.top()),
        pos2(
            (rect.right() - right_pad).max(rect.left() + 46.0),
            rect.bottom(),
        ),
    );
    let display = truncate_name(name, ((width - 62.0) / 7.2).max(6.0) as usize);
    ui.painter_at(text_clip).text(
        pos2(rect.left() + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        display,
        FontId::proportional(12.0),
        theme::TEXT_PRIMARY,
    );
    if hovered {
        let chev =
            Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(10.0, 10.0));
        paint_icon(ui.painter(), chev, Icon::ChevronRight, theme::TEXT_MUTED);
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(name)
}

/// Apple Photos / Eagle 风格无套娃媒体卡片：
/// 纯净全幅圆角缩略图画幅 + 透明底单行文件名 + 语义毛玻璃徽标 + 悬停快捷入板圆钮。
fn paint_media_card(
    ui: &mut egui::Ui,
    rect: Rect,
    resp: &egui::Response,
    item: &BrowseMedia,
    selected: bool,
) -> bool {
    let (kind_fg, kind_bg) = theme::kind_accent(item.kind);
    let hovered = resp.hovered();

    let thumb_rect = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 26.0));
    let thumb_cr = CornerRadius::same(10);

    // 选中态外辉光 + 2px Emerald 聚焦环（绘制于未裁切的父 painter 上防止切边）
    let outer_painter = ui.painter();
    if selected {
        let glow_rect = thumb_rect.expand(3.5);
        outer_painter.rect_filled(
            glow_rect,
            CornerRadius::same(13),
            Color32::from_rgba_unmultiplied(
                theme::EMERALD.r(),
                theme::EMERALD.g(),
                theme::EMERALD.b(),
                42,
            ),
        );
    }

    // 缩略图凹槽底色
    outer_painter.rect_filled(thumb_rect, thumb_cr, theme::BG_CARD_WELL);

    // 缩略图内容（严格裁切于 thumb_rect 内）
    let thumb_painter = ui.painter_at(thumb_rect);
    if let Some(tex) = item.thumbnail {
        let fit_rect = fit_rect_aspect(thumb_rect.shrink(3.0), item.thumbnail_size);
        thumb_painter.image(
            tex,
            fit_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        // 精致语义矢量占位徽章（零 Emoji / 零粗糙大文字）
        let c = thumb_rect.center();
        let pill = Rect::from_center_size(c, vec2(48.0, 48.0));
        theme::paint_glass_card(
            &thumb_painter,
            pill,
            13,
            kind_bg,
            Color32::from_rgba_unmultiplied(kind_fg.r(), kind_fg.g(), kind_fg.b(), 64),
        );
        paint_icon(
            &thumb_painter,
            Rect::from_center_size(c, vec2(22.0, 22.0)),
            kind_vector_icon(item.kind),
            kind_fg,
        );
    }

    // 缩略图画幅描边（选中 2px EMERALD 聚焦环，悬停轻亮，默认极淡 hairline）
    if selected {
        outer_painter.rect_stroke(
            thumb_rect.expand(1.0),
            CornerRadius::same(11),
            Stroke::new(2.0, theme::EMERALD),
            StrokeKind::Outside,
        );
    } else {
        outer_painter.rect_stroke(
            thumb_rect,
            thumb_cr,
            Stroke::new(
                1.0,
                if hovered {
                    theme::BORDER_HIGHLIGHT
                } else {
                    theme::BORDER_SUBTLE
                },
            ),
            StrokeKind::Inside,
        );
    }

    // 左下角超精致毛玻璃语义微胶囊（EXR / 3D / VIDEO / AUDIO / PDF）
    if item.kind != AssetKind::Image {
        let label = kind_short_label(item.kind);
        let badge_font = FontId::proportional(9.5);
        let badge_g = thumb_painter.layout_no_wrap(label.to_string(), badge_font.clone(), kind_fg);
        let badge_w = (badge_g.size().x + 12.0).max(28.0);
        let badge_r = Rect::from_min_size(
            pos2(thumb_rect.left() + 7.0, thumb_rect.bottom() - 23.0),
            vec2(badge_w, 16.0),
        );
        thumb_painter.rect_filled(
            badge_r,
            CornerRadius::same(5),
            Color32::from_rgba_unmultiplied(12, 13, 17, 210),
        );
        thumb_painter.rect_stroke(
            badge_r,
            CornerRadius::same(5),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(kind_fg.r(), kind_fg.g(), kind_fg.b(), 76),
            ),
            StrokeKind::Inside,
        );
        thumb_painter.text(
            badge_r.center(),
            Align2::CENTER_CENTER,
            label,
            badge_font,
            kind_fg,
        );
    }

    // 右上角悬停快捷 `+` 入板圆形玻璃按钮
    let mut quick_add_clicked = false;
    let add_rect = Rect::from_center_size(
        pos2(thumb_rect.right() - 17.0, thumb_rect.top() + 17.0),
        vec2(24.0, 24.0),
    );
    let add_resp = ui.interact(
        add_rect,
        ui.scope_id().with(("browse-quick-add", item.asset_id.0)),
        Sense::click(),
    );
    if hovered || add_resp.hovered() || selected {
        let add_hovered = add_resp.hovered();
        let bg = if add_hovered {
            theme::EMERALD
        } else {
            Color32::from_rgba_unmultiplied(18, 20, 26, 212)
        };
        thumb_painter.circle_filled(add_rect.center(), 12.0, bg);
        thumb_painter.circle_stroke(
            add_rect.center(),
            12.0,
            Stroke::new(
                1.0,
                if add_hovered {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 56)
                } else {
                    theme::BORDER_STRONG
                },
            ),
        );
        paint_icon(
            &thumb_painter,
            Rect::from_center_size(add_rect.center(), vec2(11.5, 11.5)),
            Icon::Plus,
            if add_hovered {
                Color32::from_rgb(8, 22, 15)
            } else {
                theme::TEXT_PRIMARY
            },
        );
        if add_resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(
                if matches!(item.kind, AssetKind::Image | AssetKind::ExrHdr) {
                    "添加到当前参考板"
                } else {
                    "打开右侧交互预览"
                },
            )
            .clicked()
        {
            quick_add_clicked = true;
        }
    }

    // 下方干净透明底的单行文件名（居中，选中带克制轻胶囊）
    let max_chars = ((rect.width() - 10.0) / 7.0).max(8.0) as usize;
    let display_name = truncate_name(&item.name, max_chars);
    let name_font = FontId::proportional(11.5);
    let name_center = pos2(rect.center().x, rect.bottom() - 11.5);
    if selected {
        let name_g = outer_painter.layout_no_wrap(
            display_name.clone(),
            name_font.clone(),
            theme::EMERALD_TEXT,
        );
        let pill_w = (name_g.size().x + 12.0).min(rect.width());
        let pill_r = Rect::from_center_size(name_center, vec2(pill_w, 18.0));
        outer_painter.rect_filled(pill_r, CornerRadius::same(5), theme::EMERALD_SOFT);
    }
    outer_painter.text(
        name_center,
        Align2::CENTER_CENTER,
        display_name,
        name_font,
        if selected {
            theme::EMERALD_TEXT
        } else if hovered {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        },
    );

    quick_add_clicked
}

fn breadcrumb_segments(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for comp in dir.components() {
        acc.push(comp);
        if matches!(comp, std::path::Component::RootDir)
            && let Some(last) = out.last_mut()
        {
            last.1 = acc.clone();
            continue;
        }
        let raw = comp.as_os_str().to_string_lossy().to_string();
        let label = raw.trim_end_matches(['\\', '/']).to_string();
        let label = if label.is_empty() { raw } else { label };
        out.push((label, acc.clone()));
    }
    out
}

fn kind_short_label(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Image => "IMG",
        AssetKind::Video => "VIDEO",
        AssetKind::Audio => "AUDIO",
        AssetKind::Sequence => "SEQ",
        AssetKind::ExrHdr => "EXR",
        AssetKind::Model3D => "3D",
        AssetKind::Pdf => "PDF",
        AssetKind::Note => "NOTE",
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// 按视觉宽度截断名称（ASCII 计 1，中文/全角字符计 2），避免中文目录或文件名撑出容器。
fn truncate_name(s: &str, max_units: usize) -> String {
    let char_w = |ch: char| if ch.is_ascii() { 1 } else { 2 };
    let total: usize = s.chars().map(char_w).sum();
    if total <= max_units {
        return s.to_string();
    }
    let budget = max_units.saturating_sub(2);
    let mut used = 0;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_w(ch);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// 在目标容器矩形内按贴图真实宽高比居中等比缩放（contain），彻底杜绝窗口拖拽导致的拉伸变形。
fn fit_rect_aspect(bounds: Rect, size: Option<[f32; 2]>) -> Rect {
    let Some([w, h]) = size else {
        return bounds;
    };
    if w <= 0.0 || h <= 0.0 || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / w).min(bounds.height() / h);
    let fit = vec2(w * scale, h * scale);
    Rect::from_center_size(bounds.center(), fit)
}

const MEDIA_SPEEDS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

fn next_media_speed(current: f32) -> f32 {
    let mut best_idx = 2usize;
    let mut best_diff = f32::INFINITY;
    for (i, &s) in MEDIA_SPEEDS.iter().enumerate() {
        let d = (s - current).abs();
        if d < best_diff {
            best_diff = d;
            best_idx = i;
        }
    }
    MEDIA_SPEEDS[(best_idx + 1) % MEDIA_SPEEDS.len()]
}

fn format_media_speed(speed: f32) -> String {
    if (speed - speed.round()).abs() < 0.01 {
        format!("{:.0}×", speed.round())
    } else if (speed * 10.0 - (speed * 10.0).round()).abs() < 0.01 {
        format!("{speed:.1}×")
    } else {
        format!("{speed:.2}×")
    }
}

/// 全屏沉浸舞台左右悬浮圆形导航按钮。
fn paint_fs_nav_arrow(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    icon: Icon,
    tooltip: &str,
) -> egui::Response {
    let resp = ui
        .interact(rect, ui.scope_id().with(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();
    let c = rect.center();
    let r = rect.width() * 0.5;
    ui.painter().circle_filled(
        pos2(c.x, c.y + 2.0),
        r,
        Color32::from_rgba_unmultiplied(0, 0, 0, 110),
    );
    ui.painter().circle_filled(
        c,
        r,
        if hovered {
            Color32::from_rgba_unmultiplied(40, 44, 54, 232)
        } else {
            Color32::from_rgba_unmultiplied(20, 22, 28, 198)
        },
    );
    ui.painter().circle_stroke(
        c,
        r,
        Stroke::new(
            1.0,
            if hovered {
                theme::BORDER_HIGHLIGHT
            } else {
                theme::BORDER_STRONG
            },
        ),
    );
    paint_icon(
        ui.painter(),
        Rect::from_center_size(c, vec2(15.0, 15.0)),
        icon,
        if hovered {
            Color32::WHITE
        } else {
            theme::TEXT_SECONDARY
        },
    );
    resp.on_hover_text(tooltip)
}

#[derive(Clone, Copy)]
struct TransportBarOpts {
    seek_step_secs: f64,
    is_audio: bool,
    wide: bool,
}

/// 毛玻璃卡片式专业音视频播放控制条（自动适配右侧 Inspector 紧凑宽与全屏影院宽屏）。
fn show_media_transport_bar(
    ui: &mut egui::Ui,
    inspector: &InspectorPreview,
    action: &mut BrowseViewAction,
    last_seek_time: &mut f64,
    scrub_pos: &mut Option<f64>,
    opts: TransportBarOpts,
) {
    let seek_step = opts.seek_step_secs.max(1.0);
    let step_label = format_seek_step(seek_step);
    let is_audio = opts.is_audio;
    let wide = opts.wide;
    let dur = inspector.media_duration_secs.max(0.0);
    if dur <= 0.0 {
        *scrub_pos = None;
    }
    let mut pos = scrub_pos
        .unwrap_or(inspector.media_position_secs)
        .clamp(0.0, dur.max(0.0));
    let playing = inspector.media_playing;
    let is_muted = inspector.media_muted || inspector.media_volume <= 0.001;
    let speed = if inspector.media_speed > 0.05 {
        inspector.media_speed
    } else {
        1.0
    };
    let speed_active = (speed - 1.0).abs() > 0.01;

    let card_w = ui.available_width().max(220.0);
    let card_h = if wide { 72.0_f32 } else { 68.0_f32 };
    let (card_rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
    theme::paint_glass_card(
        ui.painter(),
        card_rect,
        if wide { 12 } else { 11 },
        theme::BG_GLASS_CARD,
        if wide {
            theme::BORDER_STRONG
        } else {
            theme::BORDER_SUBTLE
        },
    );

    let inner = card_rect.shrink2(vec2(
        if wide { 14.0 } else { 10.0 },
        if wide { 9.0 } else { 7.0 },
    ));
    let row_w = inner.width().max(160.0);
    let show_total_time = wide || row_w >= 336.0;

    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = if wide { 5.0 } else { 4.0 };

            // 第 1 行：全宽极细 Emerald 进度条（本地 scrub_pos 锁定防回弹 + 松手提交最终位置）
            let slider_max = dur.max(1.0);
            let (slider_resp, changed) = theme::studio_slider(
                ui,
                &mut pos,
                0.0,
                slider_max,
                row_w,
                theme::EMERALD,
                dur > 0.0,
            );
            let now_t = ui.ctx().input(|i| i.time);
            if slider_resp.drag_stopped() {
                let commit = scrub_pos.take().unwrap_or(pos);
                pos = commit;
                *last_seek_time = now_t;
                action.seek_media_secs = Some(commit);
            } else if slider_resp.dragged() {
                *scrub_pos = Some(pos);
                if changed && now_t - *last_seek_time >= 0.16 {
                    *last_seek_time = now_t;
                    action.seek_media_secs = Some(pos);
                }
            } else if slider_resp.clicked() {
                *scrub_pos = None;
                if changed {
                    *last_seek_time = now_t;
                    action.seek_media_secs = Some(pos);
                }
            }

            let time_text = if dur > 0.0 && show_total_time {
                format!("{} / {}", format_media_time(pos), format_media_time(dur))
            } else {
                format_media_time(pos)
            };

            // 第 2 行：显式固定行高 main_d + 垂直居中，所有按钮/时间码/倍速/音量条严格落于同一像素中轴
            let small_d = if wide { 26.0 } else { 22.0 };
            let main_d = if wide { 32.0 } else { 28.0 };
            let vol_w = if wide { 84.0 } else { 56.0 };
            let row_h = main_d;

            ui.allocate_ui_with_layout(
                vec2(row_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(row_h);
                    ui.spacing_mut().item_spacing.x = if wide { 5.0 } else { 2.0 };

                    if is_audio
                        && icon_button_round(
                            ui,
                            Icon::SkipPrev,
                            small_d,
                            if wide { 12.0 } else { 10.5 },
                            false,
                            false,
                            "上一曲",
                        )
                        .clicked()
                    {
                        action.prev_audio_track = true;
                    }
                    if icon_button_round(
                        ui,
                        Icon::Rewind,
                        small_d,
                        if wide { 11.5 } else { 10.0 },
                        false,
                        false,
                        &format!("后退 {step_label} 秒（←）"),
                    )
                    .clicked()
                    {
                        action.seek_media_relative = Some(-seek_step);
                    }
                    if icon_button_round(
                        ui,
                        if playing { Icon::Pause } else { Icon::Play },
                        main_d,
                        if wide { 12.5 } else { 11.5 },
                        playing,
                        false,
                        "播放 / 暂停（Space）",
                    )
                    .clicked()
                    {
                        action.toggle_media_play = true;
                    }
                    if icon_button_round(
                        ui,
                        Icon::FastForward,
                        small_d,
                        if wide { 11.5 } else { 10.0 },
                        false,
                        false,
                        &format!("前进 {step_label} 秒（→）"),
                    )
                    .clicked()
                    {
                        action.seek_media_relative = Some(seek_step);
                    }
                    if is_audio
                        && icon_button_round(
                            ui,
                            Icon::SkipNext,
                            small_d,
                            if wide { 12.0 } else { 10.5 },
                            false,
                            false,
                            "下一曲",
                        )
                        .clicked()
                    {
                        action.next_audio_track = true;
                    }
                    ui.add_space(if wide { 6.0 } else { 3.0 });
                    let time_font = FontId::monospace(if wide { 11.0 } else { 10.0 });
                    let time_g = ui.painter().layout_no_wrap(
                        time_text.clone(),
                        time_font.clone(),
                        theme::TEXT_SECONDARY,
                    );
                    let (time_rect, _) =
                        ui.allocate_exact_size(vec2(time_g.size().x + 2.0, row_h), Sense::hover());
                    ui.painter().text(
                        time_rect.center(),
                        Align2::CENTER_CENTER,
                        &time_text,
                        time_font,
                        theme::TEXT_SECONDARY,
                    );

                    let right_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(right_w, row_h),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(row_h);
                            ui.spacing_mut().item_spacing.x = if wide { 5.0 } else { 2.0 };
                            let mut vol = if inspector.media_muted {
                                0.0_f64
                            } else {
                                inspector.media_volume as f64
                            };
                            if wide {
                                let pct_text = format!("{:>3.0}%", vol * 100.0);
                                let pct_font = FontId::monospace(10.5);
                                let (pct_rect, _) =
                                    ui.allocate_exact_size(vec2(32.0, row_h), Sense::hover());
                                ui.painter().text(
                                    pct_rect.center(),
                                    Align2::CENTER_CENTER,
                                    pct_text,
                                    pct_font,
                                    theme::TEXT_MUTED,
                                );
                            }
                            let (_, vol_changed) = theme::studio_slider(
                                ui,
                                &mut vol,
                                0.0,
                                1.0,
                                vol_w,
                                theme::TEXT_SECONDARY,
                                true,
                            );
                            if vol_changed {
                                action.set_media_volume = Some(vol as f32);
                            }
                            if icon_button_round(
                                ui,
                                if is_muted {
                                    Icon::VolumeMute
                                } else {
                                    Icon::VolumeHigh
                                },
                                small_d,
                                if wide { 12.5 } else { 11.5 },
                                inspector.media_muted,
                                false,
                                if is_muted { "取消静音" } else { "静音" },
                            )
                            .clicked()
                            {
                                action.toggle_media_mute = true;
                            }
                            if icon_button_round(
                                ui,
                                Icon::Repeat,
                                small_d,
                                if wide { 12.5 } else { 11.5 },
                                inspector.media_loop,
                                false,
                                "循环播放",
                            )
                            .clicked()
                            {
                                action.toggle_media_loop = true;
                            }

                            ui.add_space(if wide { 3.0 } else { 1.0 });
                            // 倍速切换胶囊（左键循环切档，右键重置 1×）
                            let speed_label = format_media_speed(speed);
                            let speed_font = FontId::monospace(if wide { 10.5 } else { 9.5 });
                            let speed_g = ui.painter().layout_no_wrap(
                                speed_label.clone(),
                                speed_font.clone(),
                                theme::TEXT_PRIMARY,
                            );
                            let pill_w = (speed_g.size().x + if wide { 12.0 } else { 9.0 })
                                .clamp(28.0, 50.0);
                            let pill_h = if wide { 22.0 } else { 20.0 };
                            let (pill_rect, pill_resp) =
                                ui.allocate_exact_size(vec2(pill_w, pill_h), Sense::click());
                            let hovered = pill_resp.hovered();
                            let cr = CornerRadius::same(6);
                            let bg = if speed_active {
                                theme::EMERALD_SOFT
                            } else if hovered {
                                theme::BG_HOVER
                            } else {
                                theme::BG_TRACK
                            };
                            let stroke = if speed_active {
                                theme::EMERALD_BORDER
                            } else if hovered {
                                theme::BORDER_STRONG
                            } else {
                                theme::HAIRLINE
                            };
                            let fg = if speed_active {
                                theme::EMERALD_TEXT
                            } else if hovered {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            ui.painter().rect_filled(pill_rect, cr, bg);
                            ui.painter().rect_stroke(
                                pill_rect,
                                cr,
                                Stroke::new(1.0, stroke),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                pill_rect.center(),
                                Align2::CENTER_CENTER,
                                speed_label,
                                speed_font,
                                fg,
                            );
                            let pill_resp = pill_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("播放倍速（左键切换，右键重置 1×）");
                            if pill_resp.secondary_clicked() {
                                action.set_media_speed = Some(1.0);
                            } else if pill_resp.clicked() {
                                action.set_media_speed = Some(next_media_speed(speed));
                            }
                        },
                    );
                },
            );
        });
    });
}

/// 真实 24 频段 PCM 音频能量频谱舞台（告别假 `sin()` 动画）。
fn paint_audio_stage(
    ui: &egui::Ui,
    stage_rect: Rect,
    name: &str,
    inspector: &InspectorPreview,
    large: bool,
) {
    let painter = ui.painter_at(stage_rect);
    let playing = inspector.media_playing;
    let levels = &inspector.audio_levels;
    let bar_count = levels.len(); // 24

    let avg_energy: f32 = levels
        .iter()
        .copied()
        .map(|v| v.clamp(0.0, 1.0))
        .sum::<f32>()
        / (bar_count as f32).max(1.0);

    let cy = stage_rect.center().y + if large { 6.0 } else { 4.0 };
    let pad_x = if large { 88.0 } else { 28.0 };
    let bar_area_w = (stage_rect.width() - pad_x * 2.0).max(120.0);
    let gap = if large { 6.0_f32 } else { 3.5_f32 };
    let bar_w = ((bar_area_w - gap * (bar_count as f32 - 1.0)) / bar_count as f32).max(2.5);
    let total_w = bar_w * bar_count as f32 + gap * (bar_count as f32 - 1.0);
    let start_x = stage_rect.center().x - total_w * 0.5;
    let max_half_h = if large {
        (stage_rect.height() * 0.28).clamp(42.0, 130.0)
    } else {
        (stage_rect.height() * 0.24).clamp(18.0, 48.0)
    };

    // 播放中时随真实能量呼吸的柔和背景光晕
    if playing {
        let glow_r = (max_half_h * (1.55 + avg_energy * 0.7)).min(stage_rect.width() * 0.42);
        let glow_a = (16.0 + avg_energy * 26.0).round().clamp(12.0, 46.0) as u8;
        painter.circle_filled(
            pos2(stage_rect.center().x, cy),
            glow_r,
            Color32::from_rgba_unmultiplied(
                theme::EMERALD.r(),
                theme::EMERALD.g(),
                theme::EMERALD.b(),
                glow_a,
            ),
        );
    }

    // 中心极细水平基准线
    painter.line_segment(
        [pos2(start_x - 10.0, cy), pos2(start_x + total_w + 10.0, cy)],
        Stroke::new(1.0, theme::HAIRLINE),
    );

    for (i, &raw_energy) in levels.iter().enumerate() {
        let energy = raw_energy.clamp(0.0, 1.0);
        let t = i as f32 / (bar_count.saturating_sub(1) as f32).max(1.0);
        let frac = if playing {
            energy.max(0.05)
        } else {
            // 未播放时静谧极低基线波形
            0.055 + energy * 0.14
        };
        let half_h = (max_half_h * frac).max(if large { 3.0 } else { 2.0 });
        let x = start_x + i as f32 * (bar_w + gap);
        let bar_r = Rect::from_min_max(pos2(x, cy - half_h), pos2(x + bar_w, cy + half_h));
        let cr = CornerRadius::same(if large { 4 } else { 2 });

        // 低频 Emerald -> 高频 Cyan 精致频段渐变
        let base_r = (theme::EMERALD.r() as f32 * (1.0 - t) + theme::CYAN_ACCENT.r() as f32 * t)
            .round() as u8;
        let base_g = (theme::EMERALD.g() as f32 * (1.0 - t) + theme::CYAN_ACCENT.g() as f32 * t)
            .round() as u8;
        let base_b = (theme::EMERALD.b() as f32 * (1.0 - t) + theme::CYAN_ACCENT.b() as f32 * t)
            .round() as u8;

        let alpha = if playing {
            (132.0 + 123.0 * energy).round().clamp(110.0, 255.0) as u8
        } else {
            68
        };
        let col = Color32::from_rgba_unmultiplied(base_r, base_g, base_b, alpha);

        if playing && energy > 0.12 {
            painter.rect_filled(
                bar_r.expand(if large { 2.0 } else { 1.2 }),
                CornerRadius::same(if large { 5 } else { 3 }),
                Color32::from_rgba_unmultiplied(
                    base_r,
                    base_g,
                    base_b,
                    (20.0 + energy * 30.0) as u8,
                ),
            );
        }
        painter.rect_filled(bar_r, cr, col);

        // 顶部微光峰值指示点
        if playing && energy > 0.08 {
            let peak_y = (cy - half_h - if large { 6.0 } else { 4.0 }).max(stage_rect.top() + 56.0);
            let peak_h = if large { 3.0 } else { 2.0 };
            let peak_rect = Rect::from_min_max(pos2(x, peak_y - peak_h), pos2(x + bar_w, peak_y));
            painter.rect_filled(
                peak_rect,
                CornerRadius::same(1),
                Color32::from_rgba_unmultiplied(
                    base_r.saturating_add(45),
                    base_g.saturating_add(35),
                    base_b.saturating_add(35),
                    235,
                ),
            );
        }
    }

    // 顶部曲目名
    let title_y = stage_rect.top() + if large { 34.0 } else { 20.0 };
    painter.text(
        pos2(stage_rect.center().x, title_y),
        Align2::CENTER_CENTER,
        truncate_name(name, if large { 62 } else { 34 }),
        FontId::proportional(if large { 18.0 } else { 13.0 }),
        theme::TEXT_PRIMARY,
    );

    // 曲目序号 + 格式信息副行
    let mut sub_parts: Vec<String> = Vec::new();
    if let Some((idx, total)) = inspector.audio_track_index {
        sub_parts.push(format!("曲目 {idx} / {total}"));
    }
    if let Some(info) = inspector.info_line.as_deref()
        && !info.trim().is_empty()
    {
        sub_parts.push(info.trim().to_string());
    }
    if !sub_parts.is_empty() {
        let sub_text = sub_parts.join(" · ");
        painter.text(
            pos2(
                stage_rect.center().x,
                title_y + if large { 24.0 } else { 17.0 },
            ),
            Align2::CENTER_CENTER,
            sub_text,
            FontId::proportional(if large { 12.0 } else { 10.5 }),
            theme::TEXT_MUTED,
        );
    }

    // 底部状态胶囊（播放中绿点柔和脉冲）
    let badge_text = if playing {
        "正在播放 · 点击暂停"
    } else {
        "音频就绪 · 点击播放"
    };
    let badge_font = FontId::proportional(if large { 11.5 } else { 10.5 });
    let badge_fg = if playing {
        theme::EMERALD_TEXT
    } else {
        theme::TEXT_MUTED
    };
    let badge_g = painter.layout_no_wrap(badge_text.to_string(), badge_font.clone(), badge_fg);
    let dot_pad = if playing { 13.0 } else { 0.0 };
    let pill_w = badge_g.size().x + 22.0 + dot_pad;
    let pill_h = if large { 24.0 } else { 20.0 };
    let pill_r = Rect::from_center_size(
        pos2(
            stage_rect.center().x,
            stage_rect.bottom() - if large { 28.0 } else { 20.0 },
        ),
        vec2(pill_w, pill_h),
    );
    painter.rect_filled(
        pill_r,
        CornerRadius::same((pill_h * 0.5) as u8),
        if playing {
            theme::EMERALD_SOFT
        } else {
            theme::BG_SURFACE
        },
    );
    painter.rect_stroke(
        pill_r,
        CornerRadius::same((pill_h * 0.5) as u8),
        Stroke::new(
            1.0,
            if playing {
                theme::EMERALD_BORDER
            } else {
                theme::HAIRLINE
            },
        ),
        StrokeKind::Inside,
    );
    if playing {
        let pulse = (ui.ctx().input(|i| i.time) * 3.8).sin() as f32 * 0.5 + 0.5;
        let dot_c = pos2(pill_r.left() + 12.0, pill_r.center().y);
        painter.circle_filled(
            dot_c,
            3.0 + pulse * 3.2,
            Color32::from_rgba_unmultiplied(
                theme::EMERALD.r(),
                theme::EMERALD.g(),
                theme::EMERALD.b(),
                (70.0 * (1.0 - pulse * 0.55)) as u8,
            ),
        );
        painter.circle_filled(dot_c, 3.0, theme::EMERALD);
    }
    painter.text(
        pos2(pill_r.center().x + dot_pad * 0.4, pill_r.center().y),
        Align2::CENTER_CENTER,
        badge_text,
        badge_font,
        badge_fg,
    );
}

fn format_seek_step(secs: f64) -> String {
    if (secs - secs.round()).abs() < 0.05 {
        format!("{:.0}", secs.round())
    } else {
        format!("{secs:.1}")
    }
}

fn format_media_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
