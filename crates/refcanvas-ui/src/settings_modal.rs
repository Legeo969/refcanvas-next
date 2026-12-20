//! Apple Pro / macOS Studio 风格精简设置中心模态窗（`Ctrl+,` 或顶栏齿轮开关）。
//!
//! - 居中 `660 × 450` 磨砂玻璃模态卡 + 暗色遮罩（点击遮罩或按 `Esc` 关闭）
//! - 左侧 `168px` 分栏导航（单边右 `HAIRLINE`）：常规与画布 / 媒体与全屏 / 快捷键 / 扩展与关于
//! - 右侧 `BG_SURFACE` 分组卡片 + `studio_switch` / `studio_slider_f32` / 分段胶囊
//!
//! 注：`refcanvas-ui` 当前未直接依赖 `serde`，因此 [`AppSettings`] 未附加 `serde` 派生；
//! 上层 `refcanvas-app` 可按字段镜像序列化或后续在 `refcanvas-ui/Cargo.toml` 启用 `serde`。

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Rect, Sense, Stroke, StrokeKind,
    pos2, vec2,
};

use crate::icons::{Icon, icon_button_sized, paint_icon};
use crate::theme;

/// 设置中心左侧导航分页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    /// 常规与画布。
    #[default]
    General,
    /// 媒体与全屏。
    Media,
    /// 快捷键速查。
    Shortcuts,
    /// 扩展桥接与关于。
    About,
}

impl SettingsTab {
    fn label(self) -> &'static str {
        match self {
            Self::General => "常规与画布",
            Self::Media => "媒体与全屏",
            Self::Shortcuts => "快捷键",
            Self::About => "扩展与关于",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Board,
            Self::Media => Icon::Play,
            Self::Shortcuts => Icon::Layers,
            Self::About => Icon::ExternalLink,
        }
    }
}

/// 可持久化、即时生效的应用全局偏好设置。
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    /// 默认缩放阻尼模式（`true` = 弹簧丝滑，`false` = 零阻尼瞬时）。
    pub default_damping_smooth: bool,
    /// 显存纹理缓存预算上限（MB，范围 `256..=4096`）。
    pub vram_budget_mb: u32,
    /// 是否显示无限画布背景点阵。
    pub show_grid_dots: bool,
    /// 音视频快进/快退步长（秒，可选 `5 / 10 / 15`）。
    pub media_seek_step_secs: u32,
    /// 音视频默认播放倍速（可选 `0.75 / 1.0 / 1.25 / 1.5`）。
    pub media_default_speed: f32,
    /// 音视频是否默认循环播放。
    pub media_default_loop: bool,
    /// 全屏预览悬浮 HUD 自动隐藏延时（秒，范围 `1.0..=5.0`）。
    pub fullscreen_hud_hide_secs: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_damping_smooth: true,
            vram_budget_mb: 512,
            show_grid_dots: true,
            media_seek_step_secs: 5,
            media_default_speed: 1.0,
            media_default_loop: false,
            fullscreen_hud_hide_secs: 1.8,
        }
    }
}

/// 渲染后端与本地 HTTP 捕获桥接只读诊断信息（由 `refcanvas-app` 同步传入）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeInfo {
    /// 本地 HTTP 捕获桥接端点（例如 `http://127.0.0.1:47123`）。
    pub endpoint: String,
    /// 捕获桥接鉴权 Token（界面自动脱敏显示）。
    pub token: String,
    /// 捕获文件与本地数据目录路径。
    pub capture_dir: String,
    /// 当前渲染后端标识（如 `DX12`）。
    pub backend: String,
    /// 当前输出表面是否为 HDR。
    pub hdr_output: bool,
    /// 应用版本号（如 `0.1.0`）。
    pub version: String,
}

/// 设置中心本帧返回给应用层的动作集合。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettingsActions {
    /// 任一设置项发生变化（应用层应立刻生效并持久化）。
    pub settings_changed: bool,
    /// 用户点击复制桥接 Token。
    pub copy_bridge_token: bool,
    /// 用户点击打开应用数据目录。
    pub open_data_dir: bool,
    /// 用户点击恢复默认设置。
    pub reset_defaults: bool,
}

/// 设置中心模态弹窗状态机。
#[derive(Debug, Clone, Default)]
pub struct SettingsModalState {
    /// 是否打开设置弹窗。
    pub open: bool,
    /// 当前选中的分页。
    pub tab: SettingsTab,
    /// 当前生效的设置数据。
    pub settings: AppSettings,
    /// 扩展桥接与版本只读信息。
    pub bridge_info: BridgeInfo,
}

impl SettingsModalState {
    /// 创建默认收起的设置中心状态。
    pub fn new() -> Self {
        Self::default()
    }

    /// 切换打开 / 关闭。
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// 在顶层渲染居中 `660 × 450` 磨砂玻璃设置中心弹窗。
    pub fn show(&mut self, ctx: &egui::Context) -> SettingsActions {
        let mut actions = SettingsActions::default();
        if !self.open {
            return actions;
        }

        // 按 Esc 关闭设置中心
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            return actions;
        }

        let screen = ctx.content_rect();
        let modal_w = 660.0_f32.min((screen.width() - 32.0).max(460.0));
        let modal_h = 450.0_f32.min((screen.height() - 48.0).max(360.0));
        let modal_rect = Rect::from_center_size(screen.center(), vec2(modal_w, modal_h));

        // 1. 半透明暗色遮罩（拦截底层事件，点击空白处关闭）
        egui::Area::new(egui::Id::unique("refcanvas-settings-backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (bg_rect, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    bg_rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied_const(6, 7, 10, 158),
                );
                if bg_resp.clicked() {
                    self.open = false;
                }
            });

        // 2. 居中磨砂玻璃模态卡
        let mut keep_open = self.open;
        egui::Area::new(egui::Id::unique("refcanvas-settings-modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_rect.min)
            .show(ctx, |ui| {
                let (card_rect, _) = ui.allocate_exact_size(modal_rect.size(), Sense::hover());
                ui.painter()
                    .add(theme::SHADOW_POPOVER.as_shape(card_rect, CornerRadius::same(16)));
                theme::paint_glass_card(
                    ui.painter(),
                    card_rect,
                    16,
                    theme::BG_GLASS_CARD,
                    theme::BORDER_STRONG,
                );

                let nav_w = 168.0_f32;
                let nav_rect = Rect::from_min_max(
                    card_rect.min,
                    pos2(card_rect.left() + nav_w, card_rect.bottom()),
                );
                let body_rect = Rect::from_min_max(
                    pos2(card_rect.left() + nav_w, card_rect.top()),
                    card_rect.max,
                );

                // 左侧导航栏柔和底色 + 单边右分割线
                let nav_cr = CornerRadius {
                    nw: 16,
                    sw: 16,
                    ne: 0,
                    se: 0,
                };
                ui.painter().rect_filled(
                    nav_rect.shrink2(vec2(1.0, 1.0)),
                    nav_cr,
                    Color32::from_rgba_unmultiplied_const(16, 17, 22, 180),
                );
                theme::paint_panel_edge(ui.painter(), nav_rect, theme::PanelEdge::Right);

                // 左侧导航内容
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(nav_rect.shrink(14.0)),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        // 标题行
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let (ic_r, _) =
                                ui.allocate_exact_size(vec2(16.0, 22.0), Sense::hover());
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(ic_r.center(), vec2(15.0, 15.0)),
                                Icon::Settings,
                                theme::EMERALD_TEXT,
                            );
                            ui.label(
                                egui::RichText::new("设置")
                                    .size(14.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                        });
                        ui.add_space(10.0);

                        for tab in [
                            SettingsTab::General,
                            SettingsTab::Media,
                            SettingsTab::Shortcuts,
                            SettingsTab::About,
                        ] {
                            let active = self.tab == tab;
                            let row_w = ui.available_width();
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(row_w, 32.0), Sense::click());
                            let hovered = resp.hovered();
                            let cr = CornerRadius::same(8);
                            if active {
                                ui.painter().rect_filled(r, cr, theme::EMERALD_SOFT);
                                ui.painter().rect_stroke(
                                    r,
                                    cr,
                                    Stroke::new(1.0, theme::EMERALD_BORDER),
                                    StrokeKind::Inside,
                                );
                            } else if hovered {
                                ui.painter().rect_filled(r, cr, theme::BG_HOVER);
                            }
                            let fg = if active {
                                theme::EMERALD_TEXT
                            } else if hovered {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            let icon_r = Rect::from_center_size(
                                pos2(r.left() + 16.0, r.center().y),
                                vec2(14.0, 14.0),
                            );
                            paint_icon(ui.painter(), icon_r, tab.icon(), fg);
                            ui.painter().text(
                                pos2(r.left() + 31.0, r.center().y),
                                Align2::LEFT_CENTER,
                                tab.label(),
                                FontId::proportional(12.5),
                                if active { theme::TEXT_PRIMARY } else { fg },
                            );
                            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                self.tab = tab;
                            }
                        }

                        // 底部快捷键提示
                        let avail_h = ui.available_height();
                        if avail_h > 30.0 {
                            ui.add_space(avail_h - 24.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                theme::keycap(ui, "Ctrl+,");
                                ui.label(
                                    egui::RichText::new("开关设置")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            });
                        }
                    },
                );

                // 右侧内容区
                let content_inner = body_rect.shrink2(vec2(20.0, 16.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(content_inner), |ui| {
                    // 顶部标题与关闭按钮
                    let hdr_h = 26.0_f32;
                    let hdr_w = ui.available_width();
                    ui.allocate_ui_with_layout(
                        vec2(hdr_w, hdr_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(hdr_h);
                            ui.label(
                                egui::RichText::new(self.tab.label())
                                    .size(15.0)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button_sized(
                                        ui,
                                        Icon::WinClose,
                                        vec2(24.0, 24.0),
                                        11.0,
                                        false,
                                        true,
                                        "关闭设置（Esc）",
                                    )
                                    .clicked()
                                    {
                                        keep_open = false;
                                    }
                                },
                            );
                        },
                    );
                    theme::h_divider(ui);
                    ui.add_space(4.0);

                    egui::ScrollArea::vertical()
                        .id_salt(("refcanvas-settings-scroll", self.tab as u8))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 10.0;
                            match self.tab {
                                SettingsTab::General => {
                                    show_general_tab(ui, &mut self.settings, &mut actions);
                                }
                                SettingsTab::Media => {
                                    show_media_tab(ui, &mut self.settings, &mut actions);
                                }
                                SettingsTab::Shortcuts => {
                                    show_shortcuts_tab(ui);
                                }
                                SettingsTab::About => {
                                    show_about_tab(ui, &self.bridge_info, &mut actions);
                                }
                            }
                        });
                });
            });

        self.open = keep_open;
        actions
    }
}

fn show_general_tab(ui: &mut egui::Ui, settings: &mut AppSettings, actions: &mut SettingsActions) {
    settings_card(ui, |ui| {
        // 默认阻尼模式
        setting_row(
            ui,
            "默认阻尼模式",
            "控制滚轮缩放与视角聚焦的过渡手感",
            |ui| {
                segmented_bool(
                    ui,
                    &mut settings.default_damping_smooth,
                    "弹簧丝滑",
                    "零阻尼瞬时",
                    actions,
                );
            },
        );
        theme::h_divider(ui);

        // 显存缓存预算
        let mut budget_mb = settings.vram_budget_mb.clamp(256, 4096) as f32;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("显存缓存预算")
                        .size(12.5)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{} MB", budget_mb.round() as u32))
                            .font(FontId::monospace(11.5))
                            .color(theme::EMERALD_TEXT),
                    );
                });
            });
            let w = ui.available_width();
            let (_, changed) = theme::studio_slider_f32(
                ui,
                &mut budget_mb,
                256.0..=4096.0,
                w,
                theme::EMERALD,
                true,
            );
            if changed {
                let snapped = ((budget_mb / 64.0).round() as u32 * 64).clamp(256, 4096);
                if snapped != settings.vram_budget_mb {
                    settings.vram_budget_mb = snapped;
                    actions.settings_changed = true;
                }
            }
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("256 MB")
                        .font(FontId::monospace(10.0))
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("4096 MB")
                            .font(FontId::monospace(10.0))
                            .color(theme::TEXT_MUTED),
                    );
                });
            });
        });
        theme::h_divider(ui);

        // 画布背景点阵
        setting_row(
            ui,
            "画布背景点阵",
            "在无限参考板背景显示参考点阵",
            |ui| {
                let resp = theme::studio_switch(ui, &mut settings.show_grid_dots);
                if resp.changed() {
                    actions.settings_changed = true;
                }
            },
        );
    });

    ui.horizontal(|ui| {
        if theme::secondary_button(ui, "恢复默认设置").clicked() {
            *settings = AppSettings::default();
            actions.reset_defaults = true;
            actions.settings_changed = true;
        }
    });
}

fn show_media_tab(ui: &mut egui::Ui, settings: &mut AppSettings, actions: &mut SettingsActions) {
    settings_card(ui, |ui| {
        // 快进/快退步长
        setting_row(
            ui,
            "快进 / 快退步长",
            "左右方向键及播放条跳转秒数",
            |ui| {
                segmented_choices(ui, |ui| {
                    for (secs, label) in [(5u32, "5 秒"), (10, "10 秒"), (15, "15 秒")] {
                        let active = settings.media_seek_step_secs == secs;
                        if segmented_pill(ui, label, active, 48.0).clicked() && !active {
                            settings.media_seek_step_secs = secs;
                            actions.settings_changed = true;
                        }
                    }
                });
            },
        );
        theme::h_divider(ui);

        // 默认倍速
        setting_row(
            ui,
            "默认播放倍速",
            "新建或切换音视频时的初始速率",
            |ui| {
                segmented_choices(ui, |ui| {
                    for (spd, label) in [
                        (0.75_f32, "0.75×"),
                        (1.0, "1×"),
                        (1.25, "1.25×"),
                        (1.5, "1.5×"),
                    ] {
                        let active = (settings.media_default_speed - spd).abs() < 0.01;
                        if segmented_pill(ui, label, active, 44.0).clicked() && !active {
                            settings.media_default_speed = spd;
                            actions.settings_changed = true;
                        }
                    }
                });
            },
        );
        theme::h_divider(ui);

        // 默认循环播放
        setting_row(
            ui,
            "默认循环播放",
            "音视频播完后自动从头重播",
            |ui| {
                let resp = theme::studio_switch(ui, &mut settings.media_default_loop);
                if resp.changed() {
                    actions.settings_changed = true;
                }
            },
        );
        theme::h_divider(ui);

        // 全屏 HUD 自动隐藏延时
        let mut hide_secs = settings.fullscreen_hud_hide_secs.clamp(1.0, 5.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("全屏 HUD 自动隐藏延时")
                        .size(12.5)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{hide_secs:.1}s"))
                            .font(FontId::monospace(11.5))
                            .color(theme::EMERALD_TEXT),
                    );
                });
            });
            let w = ui.available_width();
            let (_, changed) =
                theme::studio_slider_f32(ui, &mut hide_secs, 1.0..=5.0, w, theme::EMERALD, true);
            if changed {
                let rounded = (hide_secs * 10.0).round() / 10.0;
                if (rounded - settings.fullscreen_hud_hide_secs).abs() > 0.001 {
                    settings.fullscreen_hud_hide_secs = rounded.clamp(1.0, 5.0);
                    actions.settings_changed = true;
                }
            }
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("1.0s")
                        .font(FontId::monospace(10.0))
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("5.0s")
                            .font(FontId::monospace(10.0))
                            .color(theme::TEXT_MUTED),
                    );
                });
            });
        });
    });
}

fn show_shortcuts_tab(ui: &mut egui::Ui) {
    shortcut_group(
        ui,
        "全局",
        &[
            ("Ctrl+,", "打开 / 关闭设置中心"),
            ("F11", "切换显示器真全屏"),
            ("Ctrl+N", "新建独立窗口"),
            ("Ctrl+S", "保存全部参考板与收藏"),
        ],
    );
    shortcut_group(
        ui,
        "浏览与全屏",
        &[
            ("Space", "全屏预览 / 播放暂停"),
            ("Esc", "退出全屏或关闭弹窗"),
            ("← / →", "切换素材 / 快退快进"),
            ("F2", "重命名选中文件或文件夹"),
            ("Delete", "将选中文件移入系统回收站"),
        ],
    );
    shortcut_group(
        ui,
        "参考板",
        &[
            ("Tab", "展开 / 收起快捷资产抽屉"),
            ("G", "切换画布灰度测明度"),
            ("L", "锁定 / 解锁选中图片"),
            ("C", "裁切工具（按住或切换）"),
            ("S", "像素吸色放大镜"),
            ("R", "顺时针旋转 90°"),
            ("M", "开关仿色与 HDR 监视器"),
            ("Ctrl+Shift+D", "快速复制或拖出选中素材"),
        ],
    );
}

fn show_about_tab(ui: &mut egui::Ui, info: &BridgeInfo, actions: &mut SettingsActions) {
    let version = if info.version.is_empty() {
        "0.1.0"
    } else {
        info.version.as_str()
    };
    let backend = if info.backend.is_empty() {
        "DX12"
    } else {
        info.backend.as_str()
    };
    let endpoint = if info.endpoint.is_empty() {
        "未启动"
    } else {
        info.endpoint.as_str()
    };
    let capture_dir = if info.capture_dir.is_empty() {
        "默认应用数据目录"
    } else {
        info.capture_dir.as_str()
    };

    settings_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (badge_rect, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
            theme::paint_glass_card(
                ui.painter(),
                badge_rect,
                9,
                theme::EMERALD,
                Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            );
            ui.painter().text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                "R",
                FontId::proportional(18.0),
                Color32::from_rgb(8, 22, 15),
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    egui::RichText::new("RefCanvas Next")
                        .size(14.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new(format!("版本 {version}"))
                            .font(FontId::monospace(11.0))
                            .color(theme::TEXT_SECONDARY),
                    );
                    theme::status_badge(ui, backend, theme::BLUE_ACCENT, theme::BLUE_SOFT);
                    if info.hdr_output {
                        theme::status_badge(ui, "HDR", theme::MAGENTA, theme::MAGENTA_SOFT);
                    } else {
                        theme::status_badge(ui, "sRGB", theme::TEXT_SECONDARY, theme::BG_ELEVATED);
                    }
                });
            });
        });
    });

    settings_card(ui, |ui| {
        ui.label(
            egui::RichText::new("本地 HTTP 捕获桥接")
                .size(12.0)
                .strong()
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        info_kv_row(ui, "桥接地址", endpoint, true);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("鉴权 Token")
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let has_token = !info.token.is_empty();
                ui.add_enabled_ui(has_token, |ui| {
                    if theme::secondary_button(ui, "复制 Token").clicked() {
                        actions.copy_bridge_token = true;
                    }
                });
                ui.label(
                    egui::RichText::new(mask_token(&info.token))
                        .font(FontId::monospace(11.0))
                        .color(theme::TEXT_PRIMARY),
                );
            });
        });
        theme::h_divider(ui);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    egui::RichText::new("数据与捕获目录")
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(capture_dir)
                            .font(FontId::monospace(10.5))
                            .color(theme::TEXT_MUTED),
                    )
                    .wrap(),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::secondary_button(ui, "打开目录").clicked() {
                    actions.open_data_dir = true;
                }
            });
        });
    });
}

fn settings_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let resp = egui::Frame::NONE
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
    let r = resp.response.rect;
    if r.width() > 28.0 {
        ui.painter().line_segment(
            [
                pos2(r.left() + 10.0, r.top() + 1.0),
                pos2(r.right() - 10.0, r.top() + 1.0),
            ],
            Stroke::new(1.0, theme::GLASS_SPECULAR),
        );
    }
}

fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new(title)
                    .size(12.5)
                    .color(theme::TEXT_PRIMARY),
            );
            ui.label(
                egui::RichText::new(subtitle)
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            control(ui);
        });
    });
}

fn shortcut_group(ui: &mut egui::Ui, title: &str, items: &[(&str, &str)]) {
    settings_card(ui, |ui| {
        ui.label(
            egui::RichText::new(title)
                .size(11.5)
                .strong()
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        for (idx, &(keys, desc)) in items.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(desc)
                        .size(12.0)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::keycap(ui, keys);
                });
            });
            if idx + 1 < items.len() {
                ui.add_space(4.0);
            }
        }
    });
}

fn info_kv_row(ui: &mut egui::Ui, key: &str, value: &str, mono: bool) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(key)
                .size(12.0)
                .color(theme::TEXT_SECONDARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = if mono {
                egui::RichText::new(value)
                    .font(FontId::monospace(11.0))
                    .color(theme::TEXT_PRIMARY)
            } else {
                egui::RichText::new(value)
                    .size(12.0)
                    .color(theme::TEXT_PRIMARY)
            };
            ui.label(text);
        });
    });
}

fn segmented_choices(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(theme::BG_TRACK)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                add_contents(ui);
            });
        });
}

fn segmented_bool(
    ui: &mut egui::Ui,
    flag: &mut bool,
    true_label: &str,
    false_label: &str,
    actions: &mut SettingsActions,
) {
    segmented_choices(ui, |ui| {
        if segmented_pill(ui, false_label, !*flag, 76.0).clicked() && *flag {
            *flag = false;
            actions.settings_changed = true;
        }
        if segmented_pill(ui, true_label, *flag, 68.0).clicked() && !*flag {
            *flag = true;
            actions.settings_changed = true;
        }
    });
}

fn segmented_pill(ui: &mut egui::Ui, label: &str, active: bool, min_w: f32) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), theme::TEXT_PRIMARY);
    let w = (galley.size().x + 16.0).max(min_w);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
    if active {
        theme::paint_glass_card(
            ui.painter(),
            rect,
            6,
            theme::BG_ELEVATED,
            theme::BORDER_STRONG,
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied_const(255, 255, 255, 10),
        );
    }
    let fg = if active {
        theme::EMERALD_TEXT
    } else if resp.hovered() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// 对桥接鉴权 Token 进行首尾脱敏展示。
fn mask_token(token: &str) -> String {
    if token.is_empty() {
        return "未生成".to_string();
    }
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_match_studio_baseline() {
        let s = AppSettings::default();
        assert!(s.default_damping_smooth);
        assert_eq!(s.vram_budget_mb, 512);
        assert!(s.show_grid_dots);
        assert_eq!(s.media_seek_step_secs, 5);
        assert!((s.media_default_speed - 1.0).abs() < 1e-6);
        assert!(!s.media_default_loop);
        assert!((s.fullscreen_hud_hide_secs - 1.8).abs() < 1e-6);
    }

    #[test]
    fn mask_token_hides_middle_characters() {
        assert_eq!(mask_token(""), "未生成");
        assert_eq!(mask_token("short"), "••••••••");
        assert_eq!(mask_token("abcd12345678wxyz"), "abcd••••wxyz");
    }

    #[test]
    fn settings_modal_renders_all_tabs_headless() {
        let ctx = egui::Context::default();
        let mut modal = SettingsModalState::new();
        modal.open = true;
        for tab in [
            SettingsTab::General,
            SettingsTab::Media,
            SettingsTab::Shortcuts,
            SettingsTab::About,
        ] {
            modal.tab = tab;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = modal.show(ui.ctx());
            });
            out.textures_delta.clear();
        }
    }
}
