//! 抽屉等高网格的虚拟滚动布局计算（纯数学，可单测）。
//!
//! 抽屉里可能有上万条资产，只对当前可见行做绘制，因此布局计算必须便宜且无副作用。

/// 等高网格布局。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridLayout {
    /// 列数（至少 1）。
    pub columns: usize,
    /// 单张卡片宽度（逻辑像素）。
    pub card_width: f32,
    /// 单张卡片高度（逻辑像素）。
    pub card_height: f32,
    /// 卡片间距。
    pub spacing: f32,
    /// 资产总数。
    pub total_items: usize,
}

impl GridLayout {
    /// 依据可用宽度与最小卡片宽度推导列数。
    pub fn new(available_width: f32, total_items: usize, min_card_width: f32) -> Self {
        let spacing = 6.0;
        let min_card_width = min_card_width.max(48.0);
        let usable = (available_width - spacing).max(min_card_width);
        let columns = (((usable + spacing) / (min_card_width + spacing)).floor() as usize).max(1);
        let card_width = ((usable - spacing * (columns as f32 - 1.0)) / columns as f32).max(24.0);
        let card_height = (card_width * 0.72).max(48.0);
        Self {
            columns,
            card_width,
            card_height,
            spacing,
            total_items,
        }
    }

    /// 行高（卡片高度 + 行间距）。
    pub fn row_height(&self) -> f32 {
        self.card_height + self.spacing
    }

    /// 总行数。
    pub fn row_count(&self) -> usize {
        self.total_items.div_ceil(self.columns.max(1))
    }

    /// 内容总高度。
    pub fn total_height(&self) -> f32 {
        self.row_count() as f32 * self.row_height()
    }

    /// 某条目所在的行列 `(row, column)`。
    pub fn cell_of(&self, index: usize) -> (usize, usize) {
        let columns = self.columns.max(1);
        (index / columns, index % columns)
    }

    /// 给定滚动视口 `(scroll_top, viewport_height)` 返回需要绘制的行区间。
    ///
    /// 上下各多算 1 行作为缓冲区，避免快速滚动时出现空白条带。
    pub fn visible_rows(&self, scroll_top: f32, viewport_height: f32) -> std::ops::Range<usize> {
        let row_height = self.row_height();
        if row_height <= 0.0 || self.total_items == 0 {
            return 0..0;
        }
        let rows = self.row_count();
        let first = ((scroll_top / row_height).floor() as isize - 1).max(0) as usize;
        let visible_count = (viewport_height / row_height).ceil() as usize + 2;
        let last = (first + visible_count).min(rows);
        first.min(rows)..last
    }

    /// 给定行区间覆盖的条目区间（闭开区间）。
    pub fn items_in_rows(&self, rows: std::ops::Range<usize>) -> std::ops::Range<usize> {
        let start = (rows.start * self.columns.max(1)).min(self.total_items);
        let end = (rows.end * self.columns.max(1)).min(self.total_items);
        start..end
    }

    /// 某条目在内容坐标系中的左上角 `[x, y]`。
    pub fn card_origin(&self, index: usize) -> [f32; 2] {
        let (row, column) = self.cell_of(index);
        [
            column as f32 * (self.card_width + self.spacing),
            row as f32 * self.row_height(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_grid_derives_columns_from_width() {
        let wide = GridLayout::new(420.0, 5_000, 120.0);
        assert_eq!(wide.columns, 3);
        assert!(wide.card_width >= 120.0, "卡片宽度不得小于最小宽度");
        assert_eq!(wide.row_count(), 5_000usize.div_ceil(3));

        let narrow = GridLayout::new(80.0, 10, 120.0);
        assert_eq!(narrow.columns, 1, "极窄抽屉至少保留 1 列");
        assert_eq!(narrow.row_count(), 10);
    }

    #[test]
    fn drawer_grid_only_touches_visible_rows() {
        let layout = GridLayout::new(420.0, 5_000, 120.0);
        let rows = layout.visible_rows(0.0, 600.0);
        assert_eq!(rows.start, 0);
        assert!(rows.end <= 12, "只应计算可见的少数行，实际 {:?}", rows);

        // 滚到中段：区间应跟随滚动偏移，且总行数远小于全量。
        let middle = layout.visible_rows(layout.row_height() * 500.0, 600.0);
        assert!(middle.start >= 498 && middle.start <= 502, "{middle:?}");
        assert!(middle.end - middle.start <= 12, "{middle:?}");

        // 滚到底部时不得越界。
        let bottom = layout.visible_rows(layout.total_height(), 600.0);
        assert!(bottom.end <= layout.row_count());
        assert!(bottom.start <= bottom.end);
    }

    #[test]
    fn drawer_grid_maps_items_and_origins() {
        let layout = GridLayout::new(420.0, 100, 120.0);
        let (row, column) = layout.cell_of(layout.columns + 1);
        assert_eq!(row, 1);
        assert_eq!(column, 1);
        let origin = layout.card_origin(layout.columns + 1);
        assert!(origin[0] > 0.0);
        assert!((origin[1] - layout.row_height()).abs() < f32::EPSILON);

        let items = layout.items_in_rows(0..2);
        assert_eq!(items.start, 0);
        assert_eq!(items.end, (2 * layout.columns).min(100));
    }

    #[test]
    fn drawer_grid_handles_empty_library() {
        let layout = GridLayout::new(420.0, 0, 120.0);
        assert_eq!(layout.row_count(), 0);
        assert_eq!(layout.total_height(), 0.0);
        assert_eq!(layout.visible_rows(0.0, 600.0), 0..0);
        assert_eq!(layout.items_in_rows(0..3), 0..0);
    }
}
