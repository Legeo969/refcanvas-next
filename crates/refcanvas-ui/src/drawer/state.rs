//! Eagle 风格可折叠资产抽屉：搜索框、格式过滤、虚拟滚动网格、序列悬停搓帧与拖拽入画布。
//!
//! 本模块只做「绘制 + 产出动作」，不读磁盘、不请求纹理：
//! 缩略图由应用层解码后通过 [`DrawerAsset::thumbnail`] 传入，
//! 所有副作用都通过 [`DrawerAction`] 交回应用层执行（见执行计划书 3.2 节）。

use std::collections::HashSet;

use refcanvas_core::{AssetId, AssetKind};

use super::grid::GridLayout;
use super::scrub::{scrub_frame_index, scrub_position};

/// 卡片最小宽度（逻辑像素）。
pub const CARD_MIN_WIDTH: f32 = 132.0;
/// 展开后的抽屉宽度（逻辑像素）。
pub const DRAWER_WIDTH: f32 = 420.0;
/// 展开/收起动画时长（秒）。
pub const ANIMATION_SECONDS: f32 = 0.18;
/// 抽屉缩略图目标长边。
pub const THUMBNAIL_EDGE: u32 = 256;

/// 抽屉里的一张资产卡片。
#[derive(Debug, Clone)]
pub struct DrawerAsset {
    /// 资产标识。
    pub asset_id: AssetId,
    /// 展示名称（文件名或序列通配名）。
    pub name: String,
    /// 资产大类。
    pub kind: AssetKind,
    /// 标签。
    pub tags: Vec<String>,
    /// 原始像素尺寸 `[宽, 高]`（未知为 `[0, 0]`）。
    pub natural_size: [u32; 2],
    /// 序列帧数（非序列为 1）。
    pub frame_count: u32,
    /// 序列首帧编号（非序列为 0）。
    pub frame_start: u32,
    /// 已上传的缩略图纹理；`None` 时抽屉会请求应用层解码。
    pub thumbnail: Option<egui::TextureId>,
}

impl DrawerAsset {
    /// 创建一张尚无缩略图的卡片。
    pub fn new(asset_id: AssetId, name: impl Into<String>, kind: AssetKind) -> Self {
        Self {
            asset_id,
            name: name.into(),
            kind,
            tags: Vec::new(),
            natural_size: [0, 0],
            frame_count: 1,
            frame_start: 0,
            thumbnail: None,
        }
    }

    /// 是否为可搓帧的序列资产。
    pub fn is_sequence(&self) -> bool {
        self.frame_count > 1
    }
}

/// 抽屉过滤条件（搜索框 + 格式过滤 + 标签过滤）。
#[derive(Debug, Clone, Default)]
pub struct DrawerFilter {
    /// 搜索关键字（名称 / 标签子串，大小写不敏感）。
    pub query: String,
    /// 勾选的格式（空表示不过滤）。
    pub kinds: Vec<AssetKind>,
    /// 勾选的标签（空表示不过滤；命中任意一个即可）。
    pub tags: Vec<String>,
}

impl DrawerFilter {
    /// 判断某资产是否通过过滤。
    pub fn matches(&self, asset: &DrawerAsset) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&asset.kind) {
            return false;
        }
        if !self.tags.is_empty()
            && !self.tags.iter().any(|wanted| {
                asset
                    .tags
                    .iter()
                    .any(|own| own.eq_ignore_ascii_case(wanted))
            })
        {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        asset.name.to_lowercase().contains(&query)
            || asset
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(&query))
    }
}

/// 抽屉产出的动作（由应用层执行）。
#[derive(Debug, Clone, PartialEq)]
pub enum DrawerAction {
    /// 请求某资产的缩略图。
    RequestThumbnail {
        /// 目标资产。
        asset_id: AssetId,
        /// 目标长边像素。
        target_edge: u32,
    },
    /// 序列悬停搓帧：目标帧编号。
    ScrubFrame {
        /// 序列资产。
        asset_id: AssetId,
        /// 目标帧编号（已含首帧偏移）。
        frame: u32,
    },
    /// 从抽屉拖拽资产甩入无限画布（屏幕逻辑坐标）。
    DropAssetToCanvas {
        /// 被拖拽的资产。
        asset_id: AssetId,
        /// 松开指针时的屏幕坐标。
        screen: [f32; 2],
    },
    /// 点击选中某资产。
    SelectAsset {
        /// 被点击的资产。
        asset_id: AssetId,
    },
    /// 抽屉展开/收起状态变化。
    Toggled {
        /// 是否展开。
        open: bool,
    },
}

/// 本帧实际绘制的一张卡片（屏幕逻辑坐标）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawerCard {
    /// 卡片对应的资产。
    pub asset_id: AssetId,
    /// 卡片矩形 `[left, top, right, bottom]`（逻辑像素）。
    pub rect: [f32; 4],
}

/// 抽屉每帧的输出。
#[derive(Debug, Clone, Default)]
pub struct DrawerOutput {
    /// 本帧产生的动作。
    pub actions: Vec<DrawerAction>,
    /// 本帧真正绘制的资产（虚拟滚动可见集）。
    pub visible_assets: Vec<AssetId>,
    /// 本帧绘制的卡片矩形（拖拽预览与命中测试复用）。
    pub cards: Vec<DrawerCard>,
    /// 抽屉当前宽度（逻辑像素，动画中）。
    pub width: f32,
    /// 指针是否落在抽屉上（应用层据此抑制画布手势）。
    pub pointer_over: bool,
    /// 是否处于展开状态。
    pub open: bool,
}

/// 抽屉交互状态（渲染线程独占，不使用全局共享状态）。
#[derive(Debug)]
pub struct DrawerState {
    /// 搜索框当前是否持有键盘焦点（此时 Tab 让位给打字）。
    search_focused: bool,
    open: bool,
    progress: f32,
    filter: DrawerFilter,
    drag: Option<DragState>,
    last_scrub: Option<(AssetId, u32)>,
    requested: HashSet<AssetId>,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    asset_id: AssetId,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawerState {
    /// 创建默认收起状态的抽屉。
    pub fn new() -> Self {
        Self {
            open: false,
            search_focused: false,
            progress: 0.0,
            filter: DrawerFilter::default(),
            drag: None,
            last_scrub: None,
            requested: HashSet::new(),
        }
    }

    /// 是否展开。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 设置展开状态。
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// 切换展开/收起。
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// 过滤条件。
    pub fn filter(&self) -> &DrawerFilter {
        &self.filter
    }

    /// 可变的过滤条件。
    pub fn filter_mut(&mut self) -> &mut DrawerFilter {
        &mut self.filter
    }

    /// 动画进度（`0.0` 收起，`1.0` 完全展开）。
    pub fn progress(&self) -> f32 {
        self.progress
    }

    /// 当前宽度（逻辑像素）。
    pub fn width(&self) -> f32 {
        DRAWER_WIDTH * self.progress
    }

    /// 是否正在拖拽资产。
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 推进展开/收起动画。
    pub fn advance(&mut self, dt: f32) {
        let target = if self.open { 1.0 } else { 0.0 };
        let step = if ANIMATION_SECONDS > 0.0 {
            dt.max(0.0) / ANIMATION_SECONDS
        } else {
            1.0
        };
        if self.progress < target {
            self.progress = (self.progress + step).min(target);
        } else if self.progress > target {
            self.progress = (self.progress - step).max(target);
        }
    }

    /// 清空缩略图请求记录（切换目录 / 搜索条件变化时调用，让可见卡片重新请求）。
    pub fn reset_requests(&mut self) {
        self.requested.clear();
    }

    /// 过滤后的资产下标（保持输入顺序）。
    pub fn filtered_indices(&self, assets: &[DrawerAsset]) -> Vec<usize> {
        (0..assets.len())
            .filter(|index| self.filter.matches(&assets[*index]))
            .collect()
    }
}

impl DrawerState {
    /// 绘制抽屉并返回本帧动作（`Tab` 键切换展开/收起）。
    pub fn show(&mut self, ui: &mut egui::Ui, assets: &[DrawerAsset], dt: f32) -> DrawerOutput {
        let mut actions = Vec::new();
        // 非搜索框焦点时消费 Tab，切换后释放焦点避免同帧误吞下一次 Tab。
        let mut toggled_by_tab = false;
        if !self.search_focused
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
        {
            self.toggle();
            self.search_focused = false;
            toggled_by_tab = true;
            ui.ctx().memory_mut(|mem| {
                if let Some(id) = mem.focused() {
                    mem.surrender_focus(id);
                }
            });
            actions.push(DrawerAction::Toggled { open: self.open });
        }
        self.advance(dt);
        let width = self.width();
        if width < 1.0 {
            return DrawerOutput {
                actions,
                visible_assets: Vec::new(),
                cards: Vec::new(),
                width: 0.0,
                pointer_over: false,
                open: self.open,
            };
        }

        let indices = self.filtered_indices(assets);
        let mut kinds_present: Vec<AssetKind> = Vec::new();
        for asset in assets {
            if !kinds_present.contains(&asset.kind) {
                kinds_present.push(asset.kind);
            }
        }
        let mut visible_assets = Vec::new();
        let mut cards = Vec::new();
        let panel = egui::Panel::left("refcanvas-asset-drawer")
            .exact_size(width)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(crate::theme::BG_SURFACE)
                    .stroke(egui::Stroke::NONE)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                self.show_header(ui, assets.len(), indices.len(), &kinds_present);
                if indices.is_empty() {
                    ui.add_space(32.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(if assets.is_empty() {
                                "资产库为空"
                            } else {
                                "没有匹配的素材"
                            })
                            .size(14.0)
                            .strong()
                            .color(crate::theme::TEXT_SECONDARY),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(if assets.is_empty() {
                                "直接拖入图片到画布，或启动时传 --scan <目录>"
                            } else {
                                "尝试清空搜索词或取消格式筛选"
                            })
                            .size(11.5)
                            .color(crate::theme::TEXT_MUTED),
                        );
                    });
                    return;
                }
                let layout = GridLayout::new(ui.available_width(), indices.len(), CARD_MIN_WIDTH);
                ui.spacing_mut().item_spacing = egui::vec2(layout.spacing, layout.spacing);
                egui::ScrollArea::vertical()
                    .id_salt("refcanvas-drawer-scroll")
                    .auto_shrink([false, false])
                    .show_rows(
                        ui,
                        layout.row_height(),
                        layout.row_count(),
                        |ui, row_range| {
                            for row in row_range {
                                ui.horizontal(|ui| {
                                    for column in 0..layout.columns {
                                        let slot = row * layout.columns + column;
                                        let Some(index) = indices.get(slot) else {
                                            break;
                                        };
                                        let asset = &assets[*index];
                                        self.show_card(
                                            ui,
                                            asset,
                                            egui::vec2(layout.card_width, layout.card_height),
                                            &mut actions,
                                            &mut visible_assets,
                                            &mut cards,
                                        );
                                    }
                                });
                            }
                        },
                    );
            });

        crate::theme::paint_panel_edge(
            ui.painter(),
            panel.response.rect,
            crate::theme::PanelEdge::Right,
        );

        // Tab 切换抽屉后，egui 的焦点导航可能在同一帧把焦点落进搜索框；
        // 主动释放文本焦点，保证「Tab 展开 / 再次 Tab 收起」的切换语义稳定。
        if toggled_by_tab {
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
        }

        let pointer_over = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|pointer| panel.response.rect.contains(pointer));
        DrawerOutput {
            actions,
            visible_assets,
            cards,
            width,
            pointer_over,
            open: self.open,
        }
    }

    fn show_header(
        &mut self,
        ui: &mut egui::Ui,
        total: usize,
        filtered: usize,
        kinds_present: &[AssetKind],
    ) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("资产抽屉")
                    .size(13.5)
                    .strong()
                    .color(crate::theme::TEXT_PRIMARY),
            );
            crate::theme::status_badge(
                ui,
                &format!("{filtered}/{total}"),
                crate::theme::TEXT_SECONDARY,
                crate::theme::BG_ELEVATED,
            );
        });
        ui.add_space(6.0);
        let search_w = ui.available_width();
        let response = crate::theme::studio_search_field(
            ui,
            &mut self.filter.query,
            "搜索名称或标签…",
            search_w,
        );
        self.search_focused = response.has_focus();
        if response.changed() {
            self.reset_requests();
        }
        if !kinds_present.is_empty() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                for kind in kinds_present {
                    let selected = self.filter.kinds.contains(kind);
                    if crate::theme::pill_button(ui, kind_label(*kind), selected).clicked() {
                        if selected {
                            self.filter.kinds.retain(|item| item != kind);
                        } else {
                            self.filter.kinds.push(*kind);
                        }
                        self.reset_requests();
                    }
                }
                if !self.filter.kinds.is_empty()
                    && crate::theme::pill_button(ui, "清空", false).clicked()
                {
                    self.filter.kinds.clear();
                    self.reset_requests();
                }
            });
        }
        ui.add_space(2.0);
        crate::theme::h_divider(ui);
        ui.add_space(2.0);
    }

    fn show_card(
        &mut self,
        ui: &mut egui::Ui,
        asset: &DrawerAsset,
        size: egui::Vec2,
        actions: &mut Vec<DrawerAction>,
        visible_assets: &mut Vec<AssetId>,
        cards: &mut Vec<DrawerCard>,
    ) {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        paint_card(ui, rect, &response, asset);
        visible_assets.push(asset.asset_id);
        cards.push(DrawerCard {
            asset_id: asset.asset_id,
            rect: [rect.left(), rect.top(), rect.right(), rect.bottom()],
        });

        if asset.thumbnail.is_none() && self.requested.insert(asset.asset_id) {
            actions.push(DrawerAction::RequestThumbnail {
                asset_id: asset.asset_id,
                target_edge: THUMBNAIL_EDGE,
            });
        }

        // 序列悬停搓帧：指针横向位置映射目标帧号。
        if asset.is_sequence()
            && response.hovered()
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
            && let Some(local) =
                scrub_frame_index(pointer.x - rect.left(), rect.width(), asset.frame_count)
        {
            let frame = asset.frame_start + local;
            if self.last_scrub != Some((asset.asset_id, frame)) {
                self.last_scrub = Some((asset.asset_id, frame));
                actions.push(DrawerAction::ScrubFrame {
                    asset_id: asset.asset_id,
                    frame,
                });
            }
            let x = rect.left() + scrub_position(local, asset.frame_count) * rect.width();
            ui.painter().line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                egui::Stroke::new(2.0, egui::Color32::from_rgb(90, 200, 255)),
            );
        }

        if response.clicked() {
            actions.push(DrawerAction::SelectAsset {
                asset_id: asset.asset_id,
            });
        }
        if response.drag_started() {
            self.drag = Some(DragState {
                asset_id: asset.asset_id,
            });
        }
        if response.drag_stopped()
            && let Some(drag) = self.drag.take()
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            actions.push(DrawerAction::DropAssetToCanvas {
                asset_id: drag.asset_id,
                screen: [pointer.x, pointer.y],
            });
        }
    }
}

/// 资产大类的中文短标签。
pub fn kind_label(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Image => "图片",
        AssetKind::ExrHdr => "EXR/HDR",
        AssetKind::Video => "视频",
        AssetKind::Audio => "音频",
        AssetKind::Sequence => "序列",
        AssetKind::Model3D => "3D",
        AssetKind::Pdf => "PDF",
        AssetKind::Note => "便签",
    }
}

fn paint_card(ui: &egui::Ui, rect: egui::Rect, response: &egui::Response, asset: &DrawerAsset) {
    let painter = ui.painter_at(rect);
    let hovered = response.hovered();
    let image_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.top()),
        egui::pos2(rect.right(), (rect.bottom() - 20.0).max(rect.top() + 24.0)),
    );
    let cr = egui::CornerRadius::same(9);
    painter.rect_filled(image_rect, cr, crate::theme::BG_CARD_WELL);

    match asset.thumbnail {
        Some(texture) => {
            let draw_rect = if asset.natural_size[0] > 0 && asset.natural_size[1] > 0 {
                let w = asset.natural_size[0] as f32;
                let h = asset.natural_size[1] as f32;
                let inner = image_rect.shrink(3.0);
                let scale = (inner.width() / w).min(inner.height() / h);
                egui::Rect::from_center_size(inner.center(), egui::vec2(w * scale, h * scale))
            } else {
                image_rect.shrink(2.0)
            };
            painter.image(
                texture,
                draw_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        None => {
            let (fg, _) = crate::theme::kind_accent(asset.kind);
            painter.text(
                image_rect.center(),
                egui::Align2::CENTER_CENTER,
                kind_label(asset.kind),
                egui::FontId::proportional(11.5),
                egui::Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 180),
            );
        }
    }

    // 单层干净圆角描边（消除套娃双层边框）
    let border = if hovered {
        crate::theme::EMERALD_BORDER
    } else {
        crate::theme::HAIRLINE
    };
    painter.rect_stroke(
        image_rect,
        cr,
        egui::Stroke::new(if hovered { 1.25 } else { 1.0 }, border),
        egui::StrokeKind::Inside,
    );

    if asset.is_sequence() {
        let badge_text = format!("{}f", asset.frame_count);
        let bgal = painter.layout_no_wrap(
            badge_text,
            egui::FontId::monospace(9.5),
            crate::theme::EMERALD_TEXT,
        );
        let bw = (bgal.size().x + 10.0).max(26.0);
        let badge = egui::Rect::from_min_max(
            egui::pos2(image_rect.right() - bw - 6.0, image_rect.top() + 6.0),
            egui::pos2(image_rect.right() - 6.0, image_rect.top() + 22.0),
        );
        crate::theme::paint_glass_card(
            &painter,
            badge,
            5,
            egui::Color32::from_rgba_unmultiplied(16, 18, 24, 218),
            crate::theme::BORDER_STRONG,
        );
        painter.galley(
            egui::Align2::CENTER_CENTER
                .anchor_size(badge.center(), bgal.size())
                .min,
            bgal,
            crate::theme::EMERALD_TEXT,
        );
    }

    let name_clip = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 2.0, image_rect.bottom() + 2.0),
        egui::pos2(rect.right() - 2.0, rect.bottom()),
    );
    ui.painter_at(name_clip).text(
        egui::pos2(name_clip.left(), name_clip.center().y),
        egui::Align2::LEFT_CENTER,
        truncate_name(&asset.name, 22),
        egui::FontId::proportional(11.0),
        if hovered {
            crate::theme::TEXT_PRIMARY
        } else {
            crate::theme::TEXT_SECONDARY
        },
    );
}

fn truncate_name(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let mut out: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_assets(count: u64) -> Vec<DrawerAsset> {
        (0..count)
            .map(|index| {
                let mut asset = DrawerAsset::new(
                    AssetId(index + 1),
                    format!("shot_{:04}.png", index + 1),
                    if index % 5 == 0 {
                        AssetKind::Sequence
                    } else {
                        AssetKind::Image
                    },
                );
                asset.tags = if index % 3 == 0 {
                    vec!["portrait".to_string()]
                } else {
                    Vec::new()
                };
                if asset.kind == AssetKind::Sequence {
                    asset.frame_count = 48;
                    asset.frame_start = 1;
                }
                asset
            })
            .collect()
    }

    fn frame(
        ctx: &egui::Context,
        state: &mut DrawerState,
        assets: &[DrawerAsset],
        events: Vec<egui::Event>,
        dt: f32,
    ) -> DrawerOutput {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = DrawerOutput::default();
        let mut full = ctx.run_ui(raw_input, |ui| {
            output = state.show(ui, assets, dt);
        });
        // 测试不接 GPU：显式丢弃未应用的纹理增量（epaint 在 drop 时会 debug_assert）。
        full.textures_delta.clear();
        output
    }

    fn pointer_moved(x: f32, y: f32) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(egui::pos2(x, y)),
            egui::Event::PointerButton {
                pos: egui::pos2(x, y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn drawer_filter_matches_query_kinds_and_tags() {
        let assets = sample_assets(10);
        let mut filter = DrawerFilter::default();
        assert_eq!(assets.iter().filter(|a| filter.matches(a)).count(), 10);

        filter.query = "SHOT_0003".to_string();
        assert_eq!(assets.iter().filter(|a| filter.matches(a)).count(), 1);

        filter.query.clear();
        filter.kinds = vec![AssetKind::Sequence];
        assert_eq!(assets.iter().filter(|a| filter.matches(a)).count(), 2);

        filter.kinds.clear();
        filter.tags = vec!["portrait".to_string()];
        assert_eq!(assets.iter().filter(|a| filter.matches(a)).count(), 4);

        filter.tags = vec!["missing-tag".to_string()];
        assert_eq!(assets.iter().filter(|a| filter.matches(a)).count(), 0);

        // 未加过滤条件时抽屉展示全部资产。
        let mut state = DrawerState::new();
        assert_eq!(state.filtered_indices(&assets).len(), 10);
        state.filter_mut().kinds = vec![AssetKind::Sequence];
        assert_eq!(state.filtered_indices(&assets).len(), 2);
    }

    #[test]
    fn drawer_animation_opens_and_closes_smoothly() {
        let mut state = DrawerState::new();
        assert_eq!(state.progress(), 0.0);
        assert!(!state.is_open());

        state.set_open(true);
        state.advance(ANIMATION_SECONDS / 2.0);
        assert!((state.progress() - 0.5).abs() < 1.0e-5, "半程应为 0.5");
        assert!(state.width() > 0.0 && state.width() < DRAWER_WIDTH);
        state.advance(ANIMATION_SECONDS);
        assert_eq!(state.progress(), 1.0);
        assert_eq!(state.width(), DRAWER_WIDTH);

        state.toggle();
        assert!(!state.is_open());
        state.advance(ANIMATION_SECONDS);
        assert_eq!(state.progress(), 0.0);
        assert_eq!(state.width(), 0.0);
    }

    #[test]
    fn drawer_show_requests_thumbnails_once_per_visible_card() {
        let ctx = egui::Context::default();
        let assets = sample_assets(400);
        let mut state = DrawerState::new();
        state.set_open(true);
        state.advance(1.0);

        let first = frame(&ctx, &mut state, &assets, Vec::new(), 0.016);
        assert!(first.open);
        assert_eq!(first.width, DRAWER_WIDTH);
        assert!(!first.visible_assets.is_empty(), "展开后应有可见卡片");
        assert!(
            first.visible_assets.len() < assets.len(),
            "虚拟滚动不得渲染全部 400 张卡片，实际 {}",
            first.visible_assets.len()
        );
        assert_eq!(first.cards.len(), first.visible_assets.len());
        let requested: Vec<AssetId> = first
            .actions
            .iter()
            .filter_map(|action| match action {
                DrawerAction::RequestThumbnail {
                    asset_id,
                    target_edge,
                } => {
                    assert_eq!(*target_edge, THUMBNAIL_EDGE);
                    Some(*asset_id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(requested.len(), first.visible_assets.len());

        // 第二帧：同一批卡片已请求过，不应重复发出请求。
        let second = frame(&ctx, &mut state, &assets, Vec::new(), 0.016);
        assert!(
            second
                .actions
                .iter()
                .all(|action| !matches!(action, DrawerAction::RequestThumbnail { .. })),
            "同一可见集不得重复请求缩略图"
        );
    }

    #[test]
    fn drawer_show_scrubs_sequence_frame_on_hover() {
        let ctx = egui::Context::default();
        let mut assets = sample_assets(3);
        assets[0].frame_count = 10;
        assets[0].frame_start = 1;
        assets[0].kind = AssetKind::Sequence;
        let mut state = DrawerState::new();
        state.set_open(true);
        state.advance(1.0);

        let first = frame(&ctx, &mut state, &assets, Vec::new(), 0.016);
        let card = first
            .cards
            .iter()
            .find(|card| card.asset_id == AssetId(1))
            .expect("sequence card rect");
        let width = card.rect[2] - card.rect[0];
        let center_y = (card.rect[1] + card.rect[3]) * 0.5;

        // 指针停在卡片 50% 位置 -> 第 5 帧（首帧偏移 1）。
        let hover = frame(
            &ctx,
            &mut state,
            &assets,
            pointer_moved(card.rect[0] + width * 0.5, center_y),
            0.016,
        );
        let scrubbed: Vec<u32> = hover
            .actions
            .iter()
            .filter_map(|action| match action {
                DrawerAction::ScrubFrame { asset_id, frame } if *asset_id == AssetId(1) => {
                    Some(*frame)
                }
                _ => None,
            })
            .collect();
        assert_eq!(scrubbed, vec![6], "50% 位置应映射到第 6 帧（1..=10）");

        // 指针移到卡片右边缘 -> 末帧 10。
        let edge = frame(
            &ctx,
            &mut state,
            &assets,
            pointer_moved(card.rect[2] - 1.0, center_y),
            0.016,
        );
        let scrubbed: Vec<u32> = edge
            .actions
            .iter()
            .filter_map(|action| match action {
                DrawerAction::ScrubFrame { asset_id, frame } if *asset_id == AssetId(1) => {
                    Some(*frame)
                }
                _ => None,
            })
            .collect();
        assert_eq!(scrubbed, vec![10]);
    }

    #[test]
    fn drawer_tab_key_toggles_open_state() {
        let ctx = egui::Context::default();
        let assets = sample_assets(2);
        let mut state = DrawerState::new();
        let tab = vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let output = frame(&ctx, &mut state, &assets, tab, 0.016);
        assert!(state.is_open(), "Tab 应展开抽屉");
        assert!(
            output
                .actions
                .contains(&DrawerAction::Toggled { open: true })
        );

        let output = frame(&ctx, &mut state, &assets, Vec::new(), ANIMATION_SECONDS);
        assert!(output.width > 0.0, "展开动画后抽屉应有宽度");

        let tab = vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let output = frame(&ctx, &mut state, &assets, tab, ANIMATION_SECONDS);
        assert!(!state.is_open(), "再次 Tab 应收起抽屉");
        assert!(
            output
                .actions
                .contains(&DrawerAction::Toggled { open: false })
        );
    }

    #[test]
    fn drawer_kind_labels_are_chinese() {
        assert_eq!(kind_label(AssetKind::Image), "图片");
        assert_eq!(kind_label(AssetKind::Sequence), "序列");
        assert_eq!(kind_label(AssetKind::ExrHdr), "EXR/HDR");
    }
}
