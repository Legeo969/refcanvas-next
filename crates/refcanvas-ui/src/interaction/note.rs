//! 轻量 Markdown 便签（M4-T1）：白板内可新建便签卡片，默认渲染 Markdown 预览，
//! 双击切纯文本编辑（刻意避开 `egui` 富文本编辑的复杂度）。
//!
//! Markdown 解析是纯函数（[`parse_markdown`]），只支持标题 / 列表 / 引用 / 代码 / 段落，
//! 渲染层逐行画成 `egui` 文本，不引入任何 Markdown 第三方依赖。

use refcanvas_core::BoardItemId;

/// 便签默认卡片宽度（逻辑像素）。
pub const NOTE_DEFAULT_WIDTH: f32 = 280.0;

/// 解析后的一行 Markdown 块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownLine {
    /// 标题（级别 1–6，文本）。
    Heading(u8, String),
    /// 无序列表项。
    Bullet(String),
    /// 引用块。
    Quote(String),
    /// 代码行。
    Code(String),
    /// 普通段落。
    Paragraph(String),
    /// 空行。
    Blank,
}

/// 把 Markdown 文本解析成逐行块（单遍、无正则、无第三方依赖）。
pub fn parse_markdown(text: &str) -> Vec<MarkdownLine> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in text.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            lines.push(MarkdownLine::Code(line.to_string()));
            continue;
        }
        if trimmed.is_empty() {
            lines.push(MarkdownLine::Blank);
            continue;
        }
        if let Some((level, rest)) = heading_parts(trimmed) {
            lines.push(MarkdownLine::Heading(level, rest.to_string()));
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            lines.push(MarkdownLine::Bullet(rest.trim().to_string()));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('>') {
            lines.push(MarkdownLine::Quote(rest.trim().to_string()));
            continue;
        }
        lines.push(MarkdownLine::Paragraph(trimmed.to_string()));
    }
    lines
}

fn heading_parts(line: &str) -> Option<(u8, &str)> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line[hashes..].strip_prefix(' ')?;
    Some((hashes as u8, rest.trim()))
}

/// 一张便签卡片。
#[derive(Debug, Clone, PartialEq)]
pub struct NoteCard {
    /// 便签标识（复用白板条目 id 空间）。
    pub id: BoardItemId,
    /// 文本内容（Markdown 源码）。
    pub text: String,
    /// 是否处于纯文本编辑状态。
    pub editing: bool,
    /// 卡片左上角屏幕坐标（逻辑像素，由应用层按相机换算后写入）。
    pub screen_pos: [f32; 2],
    /// 卡片宽度（逻辑像素）。
    pub width: f32,
    /// 是否可见。
    pub open: bool,
}

impl NoteCard {
    /// 新建便签（默认处于预览状态）。
    pub fn new(id: BoardItemId, text: impl Into<String>, screen_pos: [f32; 2]) -> Self {
        Self {
            id,
            text: text.into(),
            editing: false,
            screen_pos,
            width: NOTE_DEFAULT_WIDTH,
            open: true,
        }
    }

    /// 当前文本的 Markdown 预览行。
    pub fn preview(&self) -> Vec<MarkdownLine> {
        parse_markdown(&self.text)
    }
}

/// 一帧便签输出。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NoteOutput {
    /// 文本被编辑过的便签。
    pub edited: Vec<BoardItemId>,
    /// 被关闭（`×`）的便签。
    pub closed: Vec<BoardItemId>,
    /// 本帧切换了编辑 / 预览状态的便签。
    pub toggled: Vec<BoardItemId>,
}

/// 白板便签集合（渲染线程独占）。
#[derive(Debug, Clone, Default)]
pub struct NoteBoard {
    notes: Vec<NoteCard>,
    next_id: u64,
}

impl NoteBoard {
    /// 创建空白便签板。
    pub fn new() -> Self {
        Self::default()
    }

    /// 全部便签。
    pub fn notes(&self) -> &[NoteCard] {
        &self.notes
    }

    /// 按标识查找便签。
    pub fn note(&self, id: BoardItemId) -> Option<&NoteCard> {
        self.notes.iter().find(|note| note.id == id)
    }

    /// 按标识可变查找便签。
    pub fn note_mut(&mut self, id: BoardItemId) -> Option<&mut NoteCard> {
        self.notes.iter_mut().find(|note| note.id == id)
    }

    /// 新建一张便签，返回其标识。
    pub fn create(&mut self, text: impl Into<String>, screen_pos: [f32; 2]) -> BoardItemId {
        self.next_id += 1;
        let id = BoardItemId(self.next_id);
        self.notes.push(NoteCard::new(id, text, screen_pos));
        id
    }

    /// 删除一张便签。
    pub fn remove(&mut self, id: BoardItemId) -> bool {
        let before = self.notes.len();
        self.notes.retain(|note| note.id != id);
        self.notes.len() != before
    }

    /// 便签数量。
    pub fn len(&self) -> usize {
        self.notes.len()
    }

    /// 是否没有便签。
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// 渲染全部便签卡片：默认 Markdown 预览，双击切换纯文本编辑。
    pub fn show(&mut self, ui: &mut egui::Ui) -> NoteOutput {
        let mut output = NoteOutput::default();
        let ctx = ui.ctx().clone();
        for note in &mut self.notes {
            if !note.open {
                continue;
            }
            let mut open = note.open;
            let mut close = false;
            let mut toggle = false;
            let mut changed = false;
            let note_frame = egui::Frame::NONE
                .fill(crate::theme::BG_GLASS_CARD)
                .stroke(egui::Stroke::new(1.0, crate::theme::BORDER_STRONG))
                .corner_radius(egui::CornerRadius::same(12))
                .shadow(crate::theme::SHADOW_CARD)
                .inner_margin(egui::Margin::same(12));
            egui::Window::new(format!("便签 #{}", note.id.0))
                .id(egui::Id::unique(("refcanvas-note", note.id.0)))
                .open(&mut open)
                .frame(note_frame)
                .current_pos(egui::pos2(note.screen_pos[0], note.screen_pos[1]))
                .default_width(note.width)
                .resizable(true)
                .collapsible(true)
                .show(&ctx, |ui| {
                    // 柔和暖金顶部装饰细条
                    let bar_w = ui.available_width().max(24.0);
                    let (bar_rect, _) =
                        ui.allocate_exact_size(egui::vec2(bar_w, 2.0), egui::Sense::hover());
                    ui.painter().rect_filled(
                        bar_rect,
                        egui::CornerRadius::same(1),
                        egui::Color32::from_rgba_unmultiplied(
                            crate::theme::FOLDER_GOLD.r(),
                            crate::theme::FOLDER_GOLD.g(),
                            crate::theme::FOLDER_GOLD.b(),
                            110,
                        ),
                    );
                    ui.add_space(6.0);
                    if note.editing {
                        let response = ui.add(
                            egui::TextEdit::multiline(&mut note.text)
                                .desired_rows(6)
                                .desired_width(note.width)
                                .frame(
                                    egui::Frame::NONE
                                        .fill(crate::theme::BG_CARD_WELL)
                                        .stroke(egui::Stroke::new(1.0, crate::theme::HAIRLINE))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(8)),
                                )
                                .text_color(crate::theme::TEXT_PRIMARY)
                                .hint_text("Markdown 纯文本…"),
                        );
                        if response.changed() {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::theme::pill_button(ui, "完成预览", true).clicked() {
                                toggle = true;
                            }
                        });
                    } else {
                        for line in parse_markdown(&note.text) {
                            show_line(ui, &line);
                        }
                        if note.text.trim().is_empty() {
                            ui.label(
                                egui::RichText::new("（空白便签，点击下方按钮编辑）")
                                    .size(11.5)
                                    .color(crate::theme::TEXT_MUTED),
                            );
                        }
                        ui.add_space(6.0);
                        crate::theme::h_divider(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::theme::pill_button(ui, "编辑", false).clicked() {
                                toggle = true;
                            }
                        });
                    }
                });
            if toggle {
                note.editing = !note.editing;
                output.toggled.push(note.id);
            }
            if !open {
                close = true;
            }
            if close {
                note.open = false;
                output.closed.push(note.id);
            }
            if changed {
                output.edited.push(note.id);
            }
        }
        output
    }
}

fn show_line(ui: &mut egui::Ui, line: &MarkdownLine) {
    match line {
        MarkdownLine::Heading(level, text) => {
            let size = match level {
                1 => 18.0,
                2 => 15.5,
                _ => 13.5,
            };
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(text)
                    .strong()
                    .size(size)
                    .color(crate::theme::TEXT_PRIMARY),
            );
            ui.add_space(2.0);
        }
        MarkdownLine::Bullet(text) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    egui::RichText::new("•")
                        .strong()
                        .color(crate::theme::FOLDER_GOLD),
                );
                ui.label(
                    egui::RichText::new(text)
                        .size(12.5)
                        .color(crate::theme::TEXT_PRIMARY),
                );
            });
        }
        MarkdownLine::Quote(text) => {
            let width = ui.available_width().max(40.0);
            egui::Frame::NONE
                .fill(egui::Color32::from_rgba_unmultiplied(
                    crate::theme::FOLDER_GOLD.r(),
                    crate::theme::FOLDER_GOLD.g(),
                    crate::theme::FOLDER_GOLD.b(),
                    14,
                ))
                .corner_radius(egui::CornerRadius::same(4))
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 8,
                    top: 4,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.set_min_width((width - 18.0).max(20.0));
                    let resp = ui.label(
                        egui::RichText::new(text)
                            .italics()
                            .size(12.0)
                            .color(crate::theme::TEXT_SECONDARY),
                    );
                    let bar_x = resp.rect.left() - 7.0;
                    ui.painter().line_segment(
                        [
                            egui::pos2(bar_x, resp.rect.top()),
                            egui::pos2(bar_x, resp.rect.bottom()),
                        ],
                        egui::Stroke::new(2.0, crate::theme::FOLDER_GOLD),
                    );
                });
            ui.add_space(2.0);
        }
        MarkdownLine::Code(text) => {
            egui::Frame::NONE
                .fill(crate::theme::BG_CARD_WELL)
                .corner_radius(egui::CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(text)
                            .monospace()
                            .size(11.5)
                            .color(crate::theme::EMERALD_TEXT),
                    );
                });
        }
        MarkdownLine::Paragraph(text) => {
            ui.label(
                egui::RichText::new(text)
                    .size(12.5)
                    .color(crate::theme::TEXT_PRIMARY),
            );
        }
        MarkdownLine::Blank => {
            ui.add_space(6.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_parser_handles_headings_lists_quotes_and_code() {
        let text =
            "# 标题\n## 二级\n- 第一项\n* 第二项\n> 引用\n```\nlet x = 1;\n```\n正文段落\n\n结束\n";
        let lines = parse_markdown(text);
        assert_eq!(lines[0], MarkdownLine::Heading(1, "标题".to_string()));
        assert_eq!(lines[1], MarkdownLine::Heading(2, "二级".to_string()));
        assert_eq!(lines[2], MarkdownLine::Bullet("第一项".to_string()));
        assert_eq!(lines[3], MarkdownLine::Bullet("第二项".to_string()));
        assert_eq!(lines[4], MarkdownLine::Quote("引用".to_string()));
        assert_eq!(lines[5], MarkdownLine::Code("let x = 1;".to_string()));
        assert_eq!(lines[6], MarkdownLine::Paragraph("正文段落".to_string()));
        assert_eq!(lines[7], MarkdownLine::Blank);
        assert_eq!(lines[8], MarkdownLine::Paragraph("结束".to_string()));
    }

    #[test]
    fn markdown_parser_rejects_overlong_heading_markers() {
        // 7 个 # 不是标题（GitHub 规范上限 6）。
        let lines = parse_markdown("####### 不是标题");
        assert_eq!(
            lines[0],
            MarkdownLine::Paragraph("####### 不是标题".to_string())
        );
        // `#` 后必须有空格才算标题。
        let lines = parse_markdown("#没有空格");
        assert_eq!(lines[0], MarkdownLine::Paragraph("#没有空格".to_string()));
    }

    #[test]
    fn code_block_content_is_not_parsed_as_markdown() {
        let lines = parse_markdown("```\n# 这是代码里的注释\n```");
        assert_eq!(
            lines[0],
            MarkdownLine::Code("# 这是代码里的注释".to_string())
        );
    }

    #[test]
    fn note_board_creates_and_removes_cards() {
        let mut board = NoteBoard::new();
        assert!(board.is_empty());
        let first = board.create("参考配色", [10.0, 20.0]);
        let second = board.create("## 待办\n- 对齐", [30.0, 40.0]);
        assert_ne!(first, second);
        assert_eq!(board.len(), 2);
        assert_eq!(
            board.note(first).map(|note| note.text.as_str()),
            Some("参考配色")
        );
        assert!(
            !board.note(first).expect("note").editing,
            "默认是 Markdown 预览"
        );

        let preview = board.note(second).expect("note").preview();
        assert_eq!(preview[0], MarkdownLine::Heading(2, "待办".to_string()));

        assert!(board.remove(first));
        assert!(!board.remove(first), "重复删除返回 false");
        assert_eq!(board.len(), 1);
    }

    #[test]
    fn note_board_renders_egui_frame_without_panicking() {
        let mut board = NoteBoard::new();
        let id = board.create("# 便签\n- 预览\n> 引用", [16.0, 16.0]);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        let mut output = NoteOutput::default();
        let mut full = ctx.run_ui(input, |ui| {
            output = board.show(ui);
        });
        full.textures_delta.clear();
        assert!(output.edited.is_empty(), "未交互时不应产生编辑");
        assert!(output.closed.is_empty());
        assert!(board.note(id).is_some());

        // 切到编辑态再跑一帧，确保 TextEdit 分支也不崩。
        board.note_mut(id).expect("note").editing = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(input, |ui| {
            let _ = board.show(ui);
        });
        full.textures_delta.clear();
    }
}
