//! 220px Apple Finder 风格左侧导航栏。
//!
//! - 零 Unicode 缺字方块：所有展开箭头、星标、磁盘、文件夹、参考板、回收站均采用纯 Rust 矢量图标
//! - 全部功能真实联动：
//!   - 收藏（Favorites）：点击跳转目录、点击星标取消收藏
//!   - 位置（Locations）：快捷用户目录（桌面/图片/下载）+ 真实 Windows 磁盘驱动器（C:/D:/E:/G:），点击瞬间浏览
//!   - 参考板（Boards）：支持多参考板切换与 `+` 新建真实独立参考板
//!   - 回收站（Trash）：底部固定，显示本会话移除的参考板条目计数并可一键打开恢复

use std::path::PathBuf;

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Rect, Sense, Stroke, pos2, vec2,
};

use crate::icons::{Icon, paint_icon};
use crate::theme;

/// 左侧导航栏中的位置条目（快捷目录或真实磁盘）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationEntry {
    /// 展示名（如 `D:`、`桌面`、`图片`）。
    pub label: String,
    /// 实际磁盘路径。
    pub path: PathBuf,
    /// 图标类型（磁盘或文件夹）。
    pub is_drive: bool,
}

/// 左侧导航栏状态。
#[derive(Debug, Clone)]
pub struct SidebarState {
    /// 是否展开左侧导航栏。
    pub open: bool,
    /// 收藏的目录路径列表。
    pub favorites: Vec<PathBuf>,
    /// 快捷目录与真实磁盘驱动器。
    pub locations: Vec<LocationEntry>,
    /// 当前在浏览器中打开的目录路径（用于高亮对应位置项）。
    pub active_path: Option<PathBuf>,
    /// 全部参考板名称列表。
    pub boards: Vec<String>,
    /// 当前激活的参考板下标。
    pub active_board: usize,
    /// 回收站中可恢复的条目数量。
    pub trash_count: usize,
    /// 当前是否处于回收站视图。
    pub viewing_trash: bool,
    /// 分组折叠状态。
    pub favorites_open: bool,
    pub locations_open: bool,
    pub boards_open: bool,
    /// 正在内联重命名的参考板（下标 + 当前编辑文本）。
    renaming_board: Option<(usize, String)>,
    /// 刚进入内联重命名模式（首帧自动聚焦）。
    rename_just_started: bool,
}

impl Default for SidebarState {
    fn default() -> Self {
        let locations = detect_locations();
        let default_path = locations.first().map(|entry| entry.path.clone());
        Self {
            open: true,
            favorites: Vec::new(),
            locations,
            active_path: default_path,
            boards: vec!["参考板 01".to_string()],
            active_board: 0,
            trash_count: 0,
            viewing_trash: false,
            favorites_open: true,
            locations_open: true,
            boards_open: true,
            renaming_board: None,
            rename_just_started: false,
        }
    }
}

/// 左侧导航栏触发的交互动作。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarAction {
    /// 用户点击某个磁盘或收藏目录，要求立即在浏览器中打开该目录。
    pub navigate_dir: Option<PathBuf>,
    /// 用户点击某个参考板（切换到该板并进入参考板模式）。
    pub select_board: Option<usize>,
    /// 用户点击参考板 `+` 号新建一块独立参考板。
    pub new_board: bool,
    /// 用户内联重命名某个参考板（下标, 新名称）。
    pub rename_board: Option<(usize, String)>,
    /// 用户请求删除指定参考板（至少保留 1 块）。
    pub delete_board: Option<usize>,
    /// 用户点击底部回收站。
    pub open_trash: bool,
}

impl SidebarState {
    /// 渲染 220px Apple Finder 风格左侧导航栏。
    pub fn show(&mut self, ui: &mut egui::Ui, is_browse_mode: bool) -> SidebarAction {
        let mut action = SidebarAction::default();
        if !self.open {
            return action;
        }

        let frame = egui::Frame::NONE
            .fill(theme::BG_SIDEBAR)
            .stroke(Stroke::NONE)
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 12,
                bottom: 10,
            });

        let panel_resp = egui::Panel::left("refcanvas-sidebar")
            .exact_size(220.0)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| {
                let total_h = ui.available_height();
                let scroll_h = (total_h - 46.0).max(80.0);

                egui::ScrollArea::vertical()
                    .id_salt("refcanvas-sidebar-scroll")
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;

                        // ── 1. 收藏 ──
                        let _ = section_header(ui, "收藏", &mut self.favorites_open, false);
                        if self.favorites_open {
                            if self.favorites.is_empty() {
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(8.0);
                                    ui.label(
                                        egui::RichText::new("点击位置右侧星标即可收藏")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                });
                                ui.add_space(4.0);
                            } else {
                                let mut remove_idx: Option<usize> = None;
                                for (idx, fav) in self.favorites.iter().enumerate() {
                                    let name = fav
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| fav.to_string_lossy().to_string());
                                    let active = is_browse_mode
                                        && !self.viewing_trash
                                        && self.active_path.as_ref() == Some(fav);
                                    let (clicked, star_clicked) = nav_row(
                                        ui,
                                        Icon::Folder,
                                        theme::FOLDER_GOLD,
                                        &name,
                                        active,
                                        Some(true),
                                    );
                                    if clicked {
                                        self.active_path = Some(fav.clone());
                                        self.viewing_trash = false;
                                        action.navigate_dir = Some(fav.clone());
                                    }
                                    if star_clicked {
                                        remove_idx = Some(idx);
                                    }
                                }
                                if let Some(idx) = remove_idx {
                                    self.favorites.remove(idx);
                                }
                            }
                        }

                        ui.add_space(14.0);

                        // ── 2. 位置（快捷目录 + 真实磁盘）──
                        let _ = section_header(ui, "位置", &mut self.locations_open, false);
                        if self.locations_open {
                            let locations = self.locations.clone();
                            for loc in &locations {
                                let is_fav = self.favorites.contains(&loc.path);
                                let active = is_browse_mode
                                    && !self.viewing_trash
                                    && self.active_path.as_ref() == Some(&loc.path);
                                let icon = if loc.is_drive {
                                    Icon::Drive
                                } else {
                                    Icon::Folder
                                };
                                let icon_color = if active {
                                    theme::EMERALD_TEXT
                                } else if loc.is_drive {
                                    theme::TEXT_SECONDARY
                                } else {
                                    theme::FOLDER_GOLD
                                };
                                let (clicked, star_clicked) =
                                    nav_row(ui, icon, icon_color, &loc.label, active, Some(is_fav));
                                if clicked {
                                    self.active_path = Some(loc.path.clone());
                                    self.viewing_trash = false;
                                    action.navigate_dir = Some(loc.path.clone());
                                }
                                if star_clicked {
                                    if is_fav {
                                        self.favorites.retain(|p| p != &loc.path);
                                    } else {
                                        self.favorites.push(loc.path.clone());
                                    }
                                }
                            }
                        }

                        ui.add_space(14.0);

                        // ── 3. 参考板 ──
                        if section_header(ui, "参考板", &mut self.boards_open, true) {
                            action.new_board = true;
                        }
                        if self.boards_open {
                            let board_count = self.boards.len();
                            let board_names = self.boards.clone();
                            let mut start_rename: Option<(usize, String)> = None;
                            let mut commit_rename: Option<(usize, String)> = None;
                            let mut cancel_rename = false;
                            let mut delete_req: Option<usize> = None;

                            for (idx, name) in board_names.iter().enumerate() {
                                let active = !is_browse_mode
                                    && !self.viewing_trash
                                    && idx == self.active_board;
                                let icon_color = if active {
                                    theme::EMERALD_TEXT
                                } else {
                                    theme::TEXT_SECONDARY
                                };

                                if let Some((ren_idx, buf)) = self.renaming_board.as_mut()
                                    && *ren_idx == idx
                                {
                                    let width = ui.available_width();
                                    let (rect, _) =
                                        ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
                                    theme::paint_glass_card(
                                        ui.painter(),
                                        rect,
                                        8,
                                        theme::BG_ELEVATED,
                                        theme::EMERALD_BORDER,
                                    );
                                    let icon_rect = Rect::from_center_size(
                                        pos2(rect.left() + 18.0, rect.center().y),
                                        vec2(14.0, 14.0),
                                    );
                                    paint_icon(
                                        ui.painter(),
                                        icon_rect,
                                        Icon::Board,
                                        theme::EMERALD_TEXT,
                                    );

                                    let edit_rect = Rect::from_min_max(
                                        pos2(rect.left() + 31.0, rect.top() + 3.0),
                                        pos2(
                                            (rect.right() - 8.0).max(rect.left() + 60.0),
                                            rect.bottom() - 3.0,
                                        ),
                                    );
                                    let edit_id = ui.scope_id().with(("sidebar-board-rename", idx));
                                    let edit_resp = ui.put(
                                        edit_rect,
                                        egui::TextEdit::singleline(buf)
                                            .id(edit_id)
                                            .font(FontId::proportional(12.5))
                                            .text_color(theme::TEXT_PRIMARY)
                                            .frame(egui::Frame::NONE)
                                            .margin(Margin::symmetric(3, 2)),
                                    );
                                    let just_started = self.rename_just_started;
                                    if just_started {
                                        edit_resp.request_focus();
                                        self.rename_just_started = false;
                                    }
                                    let (enter_pressed, esc_pressed) = ui.input(|i| {
                                        (
                                            i.key_pressed(egui::Key::Enter),
                                            i.key_pressed(egui::Key::Escape),
                                        )
                                    });
                                    if esc_pressed {
                                        cancel_rename = true;
                                    } else if enter_pressed
                                        || (!just_started && edit_resp.lost_focus())
                                    {
                                        let trimmed = buf.trim();
                                        if !trimmed.is_empty() && trimmed != name.as_str() {
                                            commit_rename = Some((idx, trimmed.to_string()));
                                        } else {
                                            cancel_rename = true;
                                        }
                                    }
                                } else {
                                    let (clicked, _, resp) = nav_row_with_resp(
                                        ui,
                                        Icon::Board,
                                        icon_color,
                                        name,
                                        active,
                                        None,
                                    );
                                    if resp.double_clicked() {
                                        start_rename = Some((idx, name.clone()));
                                    } else if clicked {
                                        self.active_board = idx;
                                        self.viewing_trash = false;
                                        action.select_board = Some(idx);
                                    }
                                    resp.context_menu(|ui| {
                                        if ui.button("重命名参考板").clicked() {
                                            start_rename = Some((idx, name.clone()));
                                            ui.close();
                                        }
                                        let can_delete = board_count > 1;
                                        let del_label = egui::RichText::new("删除参考板").color(
                                            if can_delete {
                                                theme::DANGER
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                        );
                                        if ui
                                            .add_enabled(can_delete, egui::Button::new(del_label))
                                            .clicked()
                                        {
                                            delete_req = Some(idx);
                                            ui.close();
                                        }
                                    });
                                }
                            }

                            if let Some((idx, new_name)) = commit_rename {
                                if let Some(slot) = self.boards.get_mut(idx) {
                                    *slot = new_name.clone();
                                }
                                self.renaming_board = None;
                                self.rename_just_started = false;
                                action.rename_board = Some((idx, new_name));
                            } else if cancel_rename {
                                self.renaming_board = None;
                                self.rename_just_started = false;
                            }
                            if let Some((idx, initial)) = start_rename {
                                self.renaming_board = Some((idx, initial));
                                self.rename_just_started = true;
                            }
                            if let Some(idx) = delete_req {
                                self.renaming_board = None;
                                self.rename_just_started = false;
                                action.delete_board = Some(idx);
                            }
                        }
                    });

                // ── 底部固定：回收站 ──
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    let sep_w = ui.available_width();
                    let (rect, resp) = ui.allocate_exact_size(vec2(sep_w, 30.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    ui.painter().line_segment(
                        [
                            pos2(rect.left() + 2.0, rect.top() - 7.0),
                            pos2(rect.right() - 2.0, rect.top() - 7.0),
                        ],
                        Stroke::new(1.0, theme::HAIRLINE),
                    );
                    let active = self.viewing_trash;
                    if active {
                        theme::paint_glass_card(
                            ui.painter(),
                            rect,
                            8,
                            theme::BG_ELEVATED,
                            theme::BORDER_STRONG,
                        );
                        let bar = Rect::from_min_size(
                            pos2(rect.left() + 3.0, rect.top() + 8.0),
                            vec2(2.5, (rect.height() - 16.0).max(8.0)),
                        );
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(2), theme::EMERALD);
                    } else if resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(8), theme::BG_HOVER);
                    }
                    let icon_fg = if active {
                        theme::EMERALD_TEXT
                    } else if resp.hovered() {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let text_fg = if active || resp.hovered() {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    };
                    let icon_rect = Rect::from_center_size(
                        pos2(rect.left() + 18.0, rect.center().y),
                        vec2(14.0, 14.0),
                    );
                    paint_icon(ui.painter(), icon_rect, Icon::Trash, icon_fg);
                    ui.painter().text(
                        pos2(rect.left() + 34.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        "回收站",
                        FontId::proportional(12.5),
                        text_fg,
                    );
                    if self.trash_count > 0 {
                        let count_str = self.trash_count.to_string();
                        let badge_galley = ui.painter().layout_no_wrap(
                            count_str,
                            FontId::monospace(10.5),
                            theme::TEXT_SECONDARY,
                        );
                        let badge_w = (badge_galley.size().x + 10.0).max(20.0);
                        let badge_rect = Rect::from_center_size(
                            pos2(rect.right() - 8.0 - badge_w * 0.5, rect.center().y),
                            vec2(badge_w, 16.0),
                        );
                        ui.painter().rect_filled(
                            badge_rect,
                            CornerRadius::same(8),
                            theme::BG_TRACK,
                        );
                        ui.painter().galley(
                            Align2::CENTER_CENTER
                                .anchor_size(badge_rect.center(), badge_galley.size())
                                .min,
                            badge_galley,
                            theme::TEXT_SECONDARY,
                        );
                    }
                    if resp.clicked() {
                        self.viewing_trash = true;
                        action.open_trash = true;
                    }
                });
            });

        theme::paint_panel_edge(
            ui.painter(),
            panel_resp.response.rect,
            theme::PanelEdge::Right,
        );

        action
    }
}

/// 绘制 Apple 风格分组标题（悬停平滑显示微亮折叠箭头与 `+` 新建按钮）。
fn section_header(ui: &mut egui::Ui, title: &str, open: &mut bool, show_add: bool) -> bool {
    let mut add_clicked = false;
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let header_hovered = resp.hovered();

    // 左侧标题文字
    ui.painter().text(
        pos2(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(11.0),
        if header_hovered {
            theme::TEXT_SECONDARY
        } else {
            theme::TEXT_MUTED
        },
    );

    // 右侧 `+` 按钮（可选）
    let mut chevron_x = rect.right() - 10.0;
    let mut plus_hovered = false;
    if show_add {
        let plus_rect =
            Rect::from_center_size(pos2(rect.right() - 10.0, rect.center().y), vec2(18.0, 18.0));
        let plus_resp = ui
            .interact(
                plus_rect,
                ui.scope_id().with((title, "add")),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        plus_hovered = plus_resp.hovered();
        if plus_hovered {
            ui.painter()
                .rect_filled(plus_rect, CornerRadius::same(5), theme::BG_HOVER);
        }
        paint_icon(
            ui.painter(),
            Rect::from_center_size(plus_rect.center(), vec2(10.0, 10.0)),
            Icon::Plus,
            if plus_hovered {
                theme::TEXT_PRIMARY
            } else if header_hovered {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            },
        );
        if plus_resp.clicked() {
            add_clicked = true;
        }
        chevron_x = rect.right() - 30.0;
    }

    // 矢量折叠箭头（悬停时平滑提亮）
    let chev_alpha = ui.ctx().animate_bool_responsive(
        resp.id.with("chev_hover"),
        header_hovered || plus_hovered || !*open,
    );
    let chev_color = if chev_alpha > 0.5 {
        theme::TEXT_SECONDARY
    } else {
        Color32::from_rgba_unmultiplied(
            theme::TEXT_MUTED.r(),
            theme::TEXT_MUTED.g(),
            theme::TEXT_MUTED.b(),
            (110.0 + 145.0 * chev_alpha) as u8,
        )
    };
    let chev_rect = Rect::from_center_size(pos2(chevron_x, rect.center().y), vec2(10.0, 10.0));
    paint_icon(
        ui.painter(),
        chev_rect,
        if *open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        chev_color,
    );

    if resp.clicked() && !add_clicked {
        *open = !*open;
    }
    add_clicked
}

/// 绘制 Apple Finder 风格导航行（圆角柔亮卡片 + 极细左指示短条 + 裁剪长名称 + 可选星标按钮）。
fn nav_row(
    ui: &mut egui::Ui,
    icon: Icon,
    icon_color: Color32,
    label: &str,
    active: bool,
    star_state: Option<bool>,
) -> (bool, bool) {
    let (clicked, star_clicked, _) =
        nav_row_with_resp(ui, icon, icon_color, label, active, star_state);
    (clicked, star_clicked)
}

/// 同 [`nav_row`]，额外返回行 `Response` 以便挂载双击或右键菜单。
fn nav_row_with_resp(
    ui: &mut egui::Ui,
    icon: Icon,
    icon_color: Color32,
    label: &str,
    active: bool,
    star_state: Option<bool>,
) -> (bool, bool, egui::Response) {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if active {
        theme::paint_glass_card(
            ui.painter(),
            rect,
            8,
            theme::BG_ELEVATED,
            theme::BORDER_STRONG,
        );
        let bar = Rect::from_min_size(
            pos2(rect.left() + 3.0, rect.top() + 8.0),
            vec2(2.5, (rect.height() - 16.0).max(8.0)),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), theme::EMERALD);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), theme::BG_HOVER);
    }

    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(14.0, 14.0));
    paint_icon(ui.painter(), icon_rect, icon, icon_color);

    let text_color = if active || resp.hovered() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let right_reserve = if star_state.is_some() { 28.0 } else { 10.0 };
    let text_clip = Rect::from_min_max(
        pos2(rect.left() + 34.0, rect.top()),
        pos2(
            (rect.right() - right_reserve).max(rect.left() + 36.0),
            rect.bottom(),
        ),
    );
    ui.painter_at(text_clip).text(
        pos2(text_clip.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        text_color,
    );

    let mut star_clicked = false;
    if let Some(is_fav) = star_state {
        let star_rect =
            Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(20.0, 20.0));
        let star_resp = ui
            .interact(
                star_rect,
                ui.scope_id().with((label, "star")),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        if is_fav || resp.hovered() || star_resp.hovered() {
            let star_icon = if is_fav { Icon::StarFilled } else { Icon::Star };
            let star_color = if is_fav {
                theme::AMBER
            } else if star_resp.hovered() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            };
            paint_icon(
                ui.painter(),
                Rect::from_center_size(star_rect.center(), vec2(11.5, 11.5)),
                star_icon,
                star_color,
            );
        }
        if star_resp.clicked() {
            star_clicked = true;
        }
    }

    (resp.clicked() && !star_clicked, star_clicked, resp)
}

/// 探测快捷用户目录与真实本地磁盘驱动器。
fn detect_locations() -> Vec<LocationEntry> {
    let mut list = Vec::new();

    // 1. 常用用户目录（桌面 / 图片 / 下载）
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .map(PathBuf::from);
    if let Some(home) = home {
        for (sub, label) in [
            ("Desktop", "桌面"),
            ("Pictures", "图片"),
            ("Downloads", "下载"),
        ] {
            let p = home.join(sub);
            if p.is_dir() {
                list.push(LocationEntry {
                    label: label.to_string(),
                    path: p,
                    is_drive: false,
                });
            }
        }
    }

    // 2. Windows 真实磁盘驱动器（A:\ - Z:\）
    #[cfg(target_os = "windows")]
    {
        for letter in b'C'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            if root.exists() {
                list.push(LocationEntry {
                    label: format!("{}:", letter as char),
                    path: root,
                    is_drive: true,
                });
            }
        }
    }

    // 3. 非 Windows 兜底
    #[cfg(not(target_os = "windows"))]
    {
        if list.is_empty() {
            list.push(LocationEntry {
                label: "根目录".to_string(),
                path: PathBuf::from("/"),
                is_drive: true,
            });
        }
    }

    list
}
