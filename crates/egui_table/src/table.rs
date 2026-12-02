use std::{
    collections::{BTreeMap, btree_map::Entry},
    ops::{Range, RangeInclusive},
};

use egui::{
    Align, Id, IdMap, IdSalt, Layout, NumExt as _, Rangef, Rect, Response, Ui, UiBuilder, Vec2,
    Vec2b, emath::GuiRounding as _,
};

use crate::{SplitScroll, SplitScrollDelegate, columns::Column};

// TODO: fix the functionality of this
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum AutoSizeMode {
    /// Never auto-size the columns.
    #[default]
    Never,

    /// Always auto-size the columns
    Always,

    /// Auto-size the columns if the parents' width changes
    OnParentResize,
}

/// The stored state of one resizable column.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct ColumnState {
    /// Current inner width of the column (see [`Table`]).
    pub width: f32,

    /// Refit the column to its content on the next frame that has rows.
    ///
    /// Set when the width was picked while the table had no rows.
    pub needs_refit: bool,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct TableState {
    /// Maps column ids to their state.
    pub columns: IdMap<ColumnState>,

    pub parent_width: Option<f32>,
}

impl ColumnState {
    fn new(width: f32) -> Self {
        Self {
            width,
            needs_refit: false,
        }
    }
}

impl TableState {
    pub fn load(ctx: &egui::Context, id: Id) -> Option<Self> {
        ctx.data_mut(|d| d.get_persisted(id))
    }

    pub fn store(self, ctx: &egui::Context, id: Id) {
        ctx.data_mut(|d| d.insert_persisted(id, self));
    }

    pub fn id(ui: &Ui, id_salt: IdSalt) -> Id {
        ui.make_persistent_id(id_salt)
    }

    pub fn reset(ctx: &egui::Context, id: Id) {
        ctx.data_mut(|d| {
            d.remove::<Self>(id);
        });
    }
}

/// Describes one of potentially many header rows.
///
/// Each header row has a fixed height.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct HeaderRow {
    /// The inner height, excluding [`egui::style::TableStyle::cell_margin`] (see [`Table`]).
    pub height: f32,

    /// If empty, it is ignored.
    ///
    /// Contains non-overlapping ranges of column indices to group together.
    /// For instance: `vec![(0..3), (3..5), (5..6)]`.
    pub groups: Vec<Range<usize>>,
}

impl HeaderRow {
    pub fn new(height: f32) -> Self {
        Self {
            height,
            groups: Default::default(),
        }
    }
}

/// A table viewer.
///
/// Designed to be fast when there are millions of rows, but only hundreds of columns.
///
/// ## Sticky columns and rows
/// You can designate a certain number of column and rows as being "sticky".
/// These won't scroll with the rest of the table.
///
/// The sticky rows are always the first ones at the top, and are usually used for the column headers.
/// The sticky columns are always the first ones on the left, useful for special columns like
/// table row number or similar.
/// A sticky column is sometimes called a "gutter".
///
/// ## Style
/// The table is painted with [`egui::style::TableStyle`] from [`egui::Visuals::table`]:
/// fills and cell margins.
/// To style one table, change the style of its [`Ui`] before showing it.
///
/// The cells are padded with [`egui::style::TableStyle::cell_margin`],
/// so the [`Ui`] given to [`TableDelegate::cell_ui`] is already inside the margin.
///
/// ## Sizes and coordinates
/// Each cell has two rects:
///
/// * **inner rect**: the cell contents. This is the [`Ui`] given to the [`TableDelegate`].
/// * **outer rect**: the inner rect plus [`egui::style::TableStyle::cell_margin`].
///
/// The outer rects of neighboring cells touch.
///
/// The API uses inner sizes: the column widths, the header heights,
/// [`TableDelegate::default_row_height`], and [`TableDelegate::row_top_offset`]
/// all exclude the margins.
///
/// ## Batteries not included
/// * You need to specify the `Table` size beforehand
/// * Does not wrap cells in scroll areas. Do that yourself.
/// * Doesn't paint any guide-lines for the rows. Paint them yourself.
pub struct Table {
    /// The columns of the table.
    columns: Vec<Column>,

    /// Salt added to the parent [`Ui::id`] to produce an [`Id`] that is unique
    /// within the parent [`Ui`].
    ///
    /// You need to set this to something unique if you have multiple tables in the same ui.
    id_salt: IdSalt,

    /// Which columns are sticky (non-scrolling)?
    num_sticky_cols: usize,

    /// The count and parameters of the sticky (non-scrolling) header rows.
    headers: Vec<HeaderRow>,

    /// Total number of rows (sticky + non-sticky).
    num_rows: u64,

    /// How to do auto-sizing of columns, if at all.
    auto_size_mode: AutoSizeMode,

    scroll_to_columns: Option<(RangeInclusive<usize>, Option<Align>)>,
    scroll_to_rows: Option<(RangeInclusive<u64>, Option<Align>)>,

    /// If true, the vertical scrollbar will stick to the bottom as the content grows.
    ///
    /// Useful for log views or terminal emulation.
    stick_to_bottom: bool,

    /// Give the row under the mouse pointer [`egui::style::TableStyle::hovered_row_fill`]?
    highlight_hovered_row: bool,

    /// [`egui::Visuals::table`], read once when the table is shown,
    /// so the layout and the painting agree even if a [`TableDelegate`] changes the style.
    style: egui::style::TableStyle,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            columns: vec![],
            id_salt: IdSalt::new("table"),
            num_sticky_cols: 0,
            headers: vec![HeaderRow::new(16.0)],
            num_rows: 0,
            auto_size_mode: AutoSizeMode::default(),
            scroll_to_columns: None,
            scroll_to_rows: None,
            stick_to_bottom: false,
            highlight_hovered_row: false,
            style: Default::default(),
        }
    }
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CellInfo {
    pub col_nr: usize,

    pub row_nr: u64,

    /// The unique [`Id`] of this table.
    pub table_id: Id,
    // We could add more stuff here, like a reference to the column
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct HeaderCellInfo {
    pub group_index: usize,

    pub col_range: Range<usize>,

    /// Header row
    pub row_nr: usize,

    /// The unique [`Id`] of this table.
    pub table_id: Id,
}

/// Data given to the delegate containing information about what is about to be rendered.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[non_exhaustive]
pub struct PrefetchInfo {
    /// The sticky columns are always visible.
    pub num_sticky_columns: usize,

    /// This range of columns are currently visible, in addition to the sticky ones.
    pub visible_columns: Range<usize>,

    /// These rows are currently visible.
    pub visible_rows: Range<u64>,

    /// The unique [`Id`] of this table.
    pub table_id: Id,
}

/// The interface that the user needs to implement to display a table.
///
/// The [`Table`] calls functions on the delegate to render the table.
pub trait TableDelegate {
    /// Called before any call to [`Self::cell_ui`] to communicate the range of visible columns and rows.
    ///
    /// You can use this to only load the data required to be viewed.
    fn prepare(&mut self, _info: &PrefetchInfo) {}

    /// The contents of a header cell in the table.
    ///
    /// The [`CellInfo::row_nr`] is which header row (usually 0).
    ///
    /// The `ui` is already inside [`egui::style::TableStyle::cell_margin`].
    fn header_cell_ui(&mut self, ui: &mut Ui, cell: &HeaderCellInfo);

    /// The contents of a row.
    ///
    /// Individual cell [`Ui`]s will be children of the ui passed to this fn, so you can e.g. use
    /// [`Ui::style_mut`] to style the whole row.
    ///
    /// This might be called multiple times per row (e.g. for sticky and non-sticky columns).
    fn row_ui(&mut self, _ui: &mut Ui, _row_nr: u64) {}

    /// The contents of a cell in the table.
    ///
    /// The [`CellInfo::row_nr`] is ignoring header rows.
    ///
    /// The `ui` is already inside [`egui::style::TableStyle::cell_margin`].
    fn cell_ui(&mut self, ui: &mut Ui, cell: &CellInfo);

    /// The sum of the inner heights of all rows above the given row.
    ///
    /// This excludes the margins (see [`Table`]).
    ///
    /// Implement this for arbitrary row heights. The default implementation uses
    /// [`Self::default_row_height`].
    ///
    /// The `ui` is the one the table is shown in.
    ///
    /// Note: must always return 0.0 for `row_nr = 0`.
    fn row_top_offset(&self, ui: &Ui, _table_id: Id, row_nr: u64) -> f32 {
        row_nr as f32 * self.default_row_height(ui)
    }

    /// Default inner height of a row (see [`Table`]).
    ///
    /// The default is the height of a line of [`egui::TextStyle::Body`] text in the given `ui`.
    ///
    /// This is used by the default implementation of [`Self::row_top_offset`].
    fn default_row_height(&self, ui: &Ui) -> f32 {
        ui.text_style_height(&egui::TextStyle::Body)
    }

    /// Is this row selected?
    ///
    /// Selected rows get [`egui::style::TableStyle::selected_row_fill`].
    fn is_row_selected(&self, _row_nr: u64) -> bool {
        false
    }
}

impl Table {
    /// Create a new table, with no columns and no headers, and zero rows.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Salt added to the parent [`Ui::id`] to produce an [`Id`] that is unique
    /// within the parent [`Ui`].
    ///
    /// You need to set this to something unique if you have multiple tables in the same ui.
    #[inline]
    pub fn id_salt(mut self, id_salt: impl egui::AsIdSalt) -> Self {
        self.id_salt = IdSalt::new(id_salt);
        self
    }

    /// Total number of rows (sticky + non-sticky).
    #[inline]
    pub fn num_rows(mut self, num_rows: u64) -> Self {
        self.num_rows = num_rows;
        self
    }

    /// The columns of the table.
    #[inline]
    pub fn columns(mut self, columns: impl Into<Vec<Column>>) -> Self {
        self.columns = columns.into();
        self
    }

    /// How many columns are sticky (non-scrolling)?
    ///
    /// Default is 0.
    #[inline]
    pub fn num_sticky_cols(mut self, num_sticky_cols: usize) -> Self {
        self.num_sticky_cols = num_sticky_cols;
        self
    }

    /// The count and parameters of the sticky (non-scrolling) header rows.
    #[inline]
    pub fn headers(mut self, headers: impl Into<Vec<HeaderRow>>) -> Self {
        self.headers = headers.into();
        self
    }

    /// How to do auto-sizing of columns, if at all.
    #[inline]
    pub fn auto_size_mode(mut self, auto_size_mode: AutoSizeMode) -> Self {
        self.auto_size_mode = auto_size_mode;
        self
    }

    /// The scroll handle will stick to the bottom position even while the content size
    /// changes dynamically.
    ///
    /// This can be useful to simulate terminal UIs or log/info scrollers.
    /// The scroll handle remains stuck until user manually changes position. Once "unstuck"
    /// it will remain focused on whatever content viewport the user left it on.
    #[inline]
    pub fn stick_to_bottom(mut self, stick: bool) -> Self {
        self.stick_to_bottom = stick;
        self
    }

    /// Give the row under the mouse pointer [`egui::style::TableStyle::hovered_row_fill`].
    ///
    /// Default is `false`.
    #[inline]
    pub fn highlight_hovered_row(mut self, highlight_hovered_row: bool) -> Self {
        self.highlight_hovered_row = highlight_hovered_row;
        self
    }

    /// Read the globally unique id, based on the current [`Self::id_salt`]
    /// and the parent id.
    #[inline]
    pub fn get_id(&self, ui: &Ui) -> Id {
        TableState::id(ui, self.id_salt)
    }

    /// Set a row to scroll to.
    ///
    /// `align` specifies if the row should be positioned in the top, center, or bottom of the view
    /// (using [`Align::TOP`], [`Align::Center`] or [`Align::BOTTOM`]).
    /// If `align` is `None`, the table will scroll just enough to bring the cursor into view.
    ///
    /// See also: [`Self::scroll_to_column`].
    #[inline]
    pub fn scroll_to_row(self, row: u64, align: Option<Align>) -> Self {
        self.scroll_to_rows(row..=row, align)
    }

    /// Scroll to a range of rows.
    ///
    /// See [`Self::scroll_to_row`] for details.
    #[inline]
    pub fn scroll_to_rows(mut self, rows: RangeInclusive<u64>, align: Option<Align>) -> Self {
        self.scroll_to_rows = Some((rows, align));
        self
    }

    /// Set a column to scroll to.
    ///
    /// `align` specifies if the column should be positioned in the left, center, or right of the view
    /// (using [`Align::LEFT`], [`Align::Center`] or [`Align::RIGHT`]).
    /// If `align` is `None`, the table will scroll just enough to bring the cursor into view.
    ///
    /// See also: [`Self::scroll_to_row`].
    #[inline]
    pub fn scroll_to_column(self, column: usize, align: Option<Align>) -> Self {
        self.scroll_to_columns(column..=column, align)
    }

    /// Scroll to a range of columns.
    ///
    /// See [`Self::scroll_to_column`] for details.
    #[inline]
    pub fn scroll_to_columns(
        mut self,
        columns: RangeInclusive<usize>,
        align: Option<Align>,
    ) -> Self {
        self.scroll_to_columns = Some((columns, align));
        self
    }

    /// The offset of the outer top of a row, from the top of the body.
    ///
    /// Always 0.0 for `row_nr = 0`.
    fn row_outer_top(
        &self,
        ui: &Ui,
        table_id: Id,
        table_delegate: &dyn TableDelegate,
        row_nr: u64,
    ) -> f32 {
        table_delegate.row_top_offset(ui, table_id, row_nr)
            + row_nr as f32 * self.style.cell_margin.sum().y
    }

    pub fn show(mut self, ui: &mut Ui, table_delegate: &mut dyn TableDelegate) -> Response {
        self.style = ui.visuals().table;
        self.num_sticky_cols = self.num_sticky_cols.at_most(self.columns.len());

        let id = TableState::id(ui, self.id_salt);
        let state = TableState::load(ui, id);
        let is_new = state.is_none();
        let do_full_sizing_pass = is_new;
        let mut state = state.unwrap_or_default();
        let has_rows = 0 < self.num_rows;

        let mut had_stored_state = Vec::with_capacity(self.columns.len());
        for (i, column) in self.columns.iter_mut().enumerate() {
            let stored = state.columns.get(&column.id_for(i)).copied();
            had_stored_state.push(stored.is_some());
            if let Some(stored) = stored {
                column.current = stored.width;
            }
            column.current = column.range.clamp(column.current);

            // A column added after the table was created, or one that was sized before
            // there were any rows, is fitted to its content once there is content to fit.
            let needs_fit = stored.is_none_or(|stored| stored.needs_refit);
            if do_full_sizing_pass || (column.resizable && has_rows && needs_fit) {
                column.auto_size_this_frame = true;
            }
        }

        let parent_width = ui.available_width();
        let auto_size = match self.auto_size_mode {
            AutoSizeMode::Never => false,
            AutoSizeMode::Always => true,
            AutoSizeMode::OnParentResize => state.parent_width != Some(parent_width),
        };
        if auto_size {
            let margins = self.columns.len() as f32 * self.style.cell_margin.sum().x;
            Column::auto_size(&mut self.columns, parent_width - margins);
        }
        state.parent_width = Some(parent_width);

        let cursor = ui.cursor().min;
        let cell_margin = self.style.cell_margin.sum();

        let col_outer_x: Vec<Rangef> = {
            let mut x = cursor.x;
            (self.columns.iter())
                .map(|column| {
                    let left = x;
                    x += cell_margin.x + column.current;
                    Rangef::new(left.round_ui(), x.round_ui())
                })
                .collect()
        };

        let mut y = cursor.y;
        let header_outer_y: Vec<Rangef> = (self.headers.iter())
            .map(|header| {
                let top = y;
                y += cell_margin.y + header.height;
                Rangef::new(top.round_ui(), y.round_ui())
            })
            .collect();
        let body_top = y.round_ui();
        let body_height = self.row_outer_top(ui, id, table_delegate, self.num_rows);

        let table_min = cursor.round_ui();
        let table_right = col_outer_x
            .last()
            .map_or(table_min.x, |outer_x| outer_x.max);
        let full_rect =
            Rect::from_min_max(table_min, egui::pos2(table_right, body_top + body_height));
        let scroll_left =
            (col_outer_x.get(self.num_sticky_cols)).map_or(table_right, |outer_x| outer_x.min);
        let scroll_content_rect =
            Rect::from_min_max(egui::pos2(scroll_left, body_top), full_rect.max);
        let sticky_size = scroll_content_rect.min - full_rect.min;

        let striped = ui.visuals().table_striped();

        let mut ui_builder = UiBuilder::new().layout(Layout::top_down(Align::Min));
        if do_full_sizing_pass {
            ui_builder = ui_builder.sizing_pass().invisible();
            ui.request_discard("Full egui_table sizing");
        }
        let response = ui.scope_builder(ui_builder, |ui| {
            // Don't wrap text in the table cells.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend); // TODO: I think this is default for horizontal layouts anyway?

            let num_columns = self.columns.len();

            for (col_nr, column) in self.columns.iter_mut().enumerate() {
                if column.resizable {
                    let column_resize_id = id.with(column.id_for(col_nr)).with("resize");
                    if let Some(response) = ui.read_response(column_resize_id)
                        && response.double_clicked()
                    {
                        column.auto_size_this_frame = true;
                    }
                }
                if column.auto_size_this_frame {
                    ui.request_discard("egui_table column sizing");
                }
            }

            // The table is anchored at the top left of the space it is given,
            // and is at most as large as that space:
            let table_rect =
                Rect::from_min_size(full_rect.min, full_rect.size().min(ui.available_size()));

            ui.push_id(id, |ui| {
                let split_scroll = SplitScroll {
                    scroll_enabled: Vec2b::new(true, true),
                    fixed_size: sticky_size,
                    scroll_outer_size: (ui.available_size() - sticky_size).at_least(Vec2::ZERO),
                    scroll_content_size: scroll_content_rect.size(),
                    stick_to_bottom: self.stick_to_bottom,
                };
                let mut delegate = TableSplitScrollDelegate {
                    id,
                    table_delegate,
                    state: &mut state,
                    table: &mut self,
                    col_outer_x,
                    header_outer_y,
                    full_rect,
                    scroll_content_rect,
                    max_column_widths: vec![0.0; num_columns],
                    visible_column_lines: Default::default(),
                    do_full_sizing_pass,
                    striped,
                    viewport: Rect::from_min_size(ui.cursor().min, ui.available_size())
                        .intersect(ui.clip_rect()),
                    table_rect,
                    has_prefetched: false,
                };
                split_scroll.show(ui, &mut delegate);
            });
        });

        for (i, (column, had_stored_state)) in
            std::iter::zip(&self.columns, had_stored_state).enumerate()
        {
            if !column.resizable {
                continue;
            }

            // Columns that were outside the viewport were never measured.
            // Store their width anyway, so we don't keep re-sizing them every frame.
            let column_state = state
                .columns
                .entry(column.id_for(i))
                .or_insert_with(|| ColumnState::new(column.current));

            if has_rows {
                if column.auto_size_this_frame {
                    column_state.needs_refit = false;
                }
            } else if column.auto_size_this_frame || !had_stored_state {
                column_state.needs_refit = true;
            }
        }

        state.store(ui, id);
        response.response
    }
}

#[derive(Clone, Copy, Debug)]
struct ColumnResizer {
    scroll_offset: Vec2,

    top: f32,
}

fn update(map: &mut BTreeMap<usize, ColumnResizer>, key: usize, value: ColumnResizer) {
    match map.entry(key) {
        Entry::Vacant(entry) => {
            entry.insert(value);
        }
        Entry::Occupied(mut entry) => {
            entry.get_mut().top = entry.get_mut().top.min(value.top);
        }
    }
}

struct TableSplitScrollDelegate<'a> {
    id: Id,
    table_delegate: &'a mut dyn TableDelegate,
    table: &'a mut Table,
    state: &'a mut TableState,

    /// The x range of the outer rects of each column, when not scrolled (see [`Table`]).
    col_outer_x: Vec<Rangef>,

    /// The y range of the outer rects of each header row (see [`Table`]).
    header_outer_y: Vec<Rangef>,

    /// The whole table when not scrolled, including the parts that don't fit in the view.
    full_rect: Rect,

    /// The part of [`Self::full_rect`] that scrolls both ways:
    /// right of the sticky columns, and below the header.
    scroll_content_rect: Rect,

    /// Actual width of the widest element in each column
    max_column_widths: Vec<f32>,

    /// Key is column number. The resizer is to the right of the column.
    visible_column_lines: BTreeMap<usize, ColumnResizer>,

    do_full_sizing_pass: bool,

    /// Give odd rows [`egui::style::TableStyle::stripe_fill`]?
    ///
    /// The header counts as row 0, so with a header the first body row is striped.
    striped: bool,

    /// The visible part of the space given to the table, including the header.
    viewport: Rect,

    /// The visible part of [`Self::full_rect`].
    /// Smaller than the space given to it, if the table is smaller.
    table_rect: Rect,

    has_prefetched: bool,
}

impl TableSplitScrollDelegate<'_> {
    /// The y range of the outer rects of a body row, when not scrolled.
    fn row_outer_y(&self, ui: &Ui, row_nr: u64) -> Rangef {
        let Self {
            id,
            table,
            table_delegate,
            ..
        } = self;
        let body_top = self.scroll_content_rect.top();
        let outer_top = |row_nr| table.row_outer_top(ui, *id, *table_delegate, row_nr);
        Rangef::new(
            body_top + outer_top(row_nr),
            body_top + outer_top(row_nr + 1),
        )
    }

    /// Which row is at the given y coordinate, when not scrolled?
    fn row_nr_at(&self, ui: &Ui, y: f32) -> u64 {
        partition_point(0..=self.table.num_rows, |row_nr| {
            y <= self.row_outer_y(ui, row_nr).min
        })
        .saturating_sub(1)
    }

    /// The columns that are stuck to the left side.
    fn sticky_columns(&self) -> Range<usize> {
        0..self.table.num_sticky_cols
    }

    /// The columns that scroll horizontally.
    fn scrolling_columns(&self) -> Range<usize> {
        self.table.num_sticky_cols..self.table.columns.len()
    }

    /// The scroll offset that applies to the given column.
    fn column_scroll_offset(&self, col_nr: usize, scroll_offset: Vec2) -> Vec2 {
        if col_nr < self.table.num_sticky_cols {
            Vec2::ZERO
        } else {
            scroll_offset
        }
    }

    /// Show all header groups.
    ///
    /// The sticky columns stay in place, and the other columns move by `scroll_offset`.
    /// A group with a sticky column is never narrower than its sticky part.
    /// Other groups are clipped at the sticky columns, so they slide under them.
    fn header_ui(&mut self, ui: &mut Ui, scroll_offset: Vec2) {
        let num_sticky_cols = self.table.num_sticky_cols;

        for (row_nr, header_row) in self.table.headers.iter().enumerate() {
            let groups = if header_row.groups.is_empty() {
                (0..self.table.columns.len()).map(|i| i..i + 1).collect()
            } else {
                header_row.groups.clone()
            };

            let y_range = self.header_outer_y[row_nr];
            let table_style = self.table.style;

            let row_rect = Rect::from_x_y_ranges(self.table_rect.x_range(), y_range);
            ui.painter()
                .rect_filled(row_rect, 0.0, table_style.header_fill);

            for (group_index, col_range) in groups.into_iter().enumerate() {
                let start = col_range.start;
                let end = col_range.end;

                let left =
                    self.col_outer_x[start].min - self.column_scroll_offset(start, scroll_offset).x;
                let mut right = self.col_outer_x[end - 1].max
                    - self.column_scroll_offset(end - 1, scroll_offset).x;
                let mut visible_rect = ui.clip_rect();
                if start < num_sticky_cols {
                    right = right.at_least(self.col_outer_x[end.at_most(num_sticky_cols) - 1].max);
                } else {
                    visible_rect.min.x =
                        visible_rect.min.x.at_least(self.scroll_content_rect.left());
                }
                let outer_rect = Rect::from_x_y_ranges(left..=right, y_range);

                if !self.do_full_sizing_pass
                    && !visible_rect.x_range().intersects(outer_rect.x_range())
                {
                    continue; // Not visible
                }

                if 0 < start
                    && self.table.columns[start - 1].resizable
                    && visible_rect.x_range().contains(left)
                {
                    // The previous column is resizable, so make sure the resize line goes to above this heading:
                    let scroll_offset = self.column_scroll_offset(start - 1, scroll_offset);
                    update(
                        &mut self.visible_column_lines,
                        start - 1,
                        ColumnResizer {
                            scroll_offset,
                            top: y_range.min,
                        },
                    );
                }

                let clip_rect = outer_rect.intersect(visible_rect);

                let last_column = &self.table.columns[end - 1];
                let auto_size_this_frame = last_column.auto_size_this_frame; // TODO: correct?

                let mut inner_rect = outer_rect - table_style.cell_margin;
                if auto_size_this_frame {
                    // Note: we shrink the contents when auto-sizing, but not the clip rect! This is to avoid flicker.
                    inner_rect.max.x = inner_rect.min.x
                        + self.table.columns[start..end]
                            .iter()
                            .map(|column| column.range.min)
                            .sum::<f32>();
                }
                let mut ui_builder = UiBuilder::new()
                    .max_rect(inner_rect)
                    .id_salt(("header", row_nr, group_index))
                    .layout(egui::Layout::left_to_right(egui::Align::Center));
                if auto_size_this_frame {
                    ui_builder = ui_builder.sizing_pass();
                }
                let mut cell_ui = ui.new_child(ui_builder);
                cell_ui.shrink_clip_rect(clip_rect);

                self.table_delegate.header_cell_ui(
                    &mut cell_ui,
                    &HeaderCellInfo {
                        group_index,
                        col_range,
                        row_nr,
                        table_id: self.id,
                    },
                );

                if start + 1 == end {
                    // normal single-column group
                    let col_nr = start;
                    let column = &self.table.columns[start];
                    let width = &mut self.max_column_widths[col_nr];
                    *width = width.max(cell_ui.min_size().x);

                    // Save column lines for later interaction:
                    if column.resizable && visible_rect.x_range().contains(right) {
                        let scroll_offset = self.column_scroll_offset(col_nr, scroll_offset);
                        update(
                            &mut self.visible_column_lines,
                            col_nr,
                            ColumnResizer {
                                scroll_offset,
                                top: y_range.min,
                            },
                        );
                    }
                }
            }
        }
    }

    /// Paint the fill of a body row.
    fn paint_row_background(&self, row_ui: &Ui, row_nr: u64, row_rect: Rect) {
        let visuals = row_ui.visuals();
        let painter = row_ui.painter();
        let has_header = !self.table.headers.is_empty();
        if self.striped && (u64::from(has_header) + row_nr) % 2 == 1 {
            painter.rect_filled(row_rect, 0.0, visuals.table_stripe_fill());
        }

        if self.table_delegate.is_row_selected(row_nr) {
            painter.rect_filled(row_rect, 0.0, visuals.table_selected_row_fill());
        } else if self.table.highlight_hovered_row && self.is_row_hovered(row_ui, row_rect) {
            painter.rect_filled(row_rect, 0.0, visuals.table_hovered_row_fill());
        }
    }

    /// Is the mouse pointer over the visible part of this row, in any of the regions?
    ///
    /// Not while something is dragged, e.g. a scroll bar or a resize line.
    fn is_row_hovered(&self, row_ui: &Ui, row_rect: Rect) -> bool {
        let ctx = row_ui.ctx();
        if ctx.dragged_id().is_some() {
            return false;
        }
        let mut body_rect = self.table_rect.intersect(self.viewport);
        body_rect.min.y = body_rect.min.y.at_least(self.scroll_content_rect.top());
        let hover_rect = Rect::from_x_y_ranges(body_rect.x_range(), row_rect.y_range());
        ctx.rect_contains_pointer(row_ui.layer_id(), hover_rect.intersect(body_rect))
    }

    /// Show the cells of the visible rows in `region_cols`.
    fn region_ui(
        &mut self,
        ui: &mut Ui,
        scroll_offset: Vec2,
        region_cols: Range<usize>,
        do_prefetch: bool,
    ) {
        // Used to find the visible range of columns and rows:
        let viewport = ui.clip_rect().translate(scroll_offset);

        let col_range = if region_cols.is_empty() || viewport.left() == viewport.right() {
            0..0
        } else if self.do_full_sizing_pass {
            // We do the UI for all columns during a sizing pass, so we can auto-size ALL columns
            region_cols
        } else {
            // Only paint the visible columns:
            let col_idx_at = |x: f32| -> usize {
                self.col_outer_x
                    .partition_point(|outer_x| outer_x.min < x)
                    .saturating_sub(1)
            };

            // Clamp to the region, so a column at the border is not shown in both regions:
            let end = (col_idx_at(viewport.max.x) + 1).at_most(region_cols.end);
            col_idx_at(viewport.min.x).clamp(region_cols.start, end)..end
        };

        let row_range = if self.table.num_rows == 0 || viewport.top() == viewport.bottom() {
            0..0
        } else {
            // Only paint the visible rows:
            let row_idx_at = |y: f32| -> u64 {
                self.row_nr_at(ui, y)
                    .at_most(self.table.num_rows.saturating_sub(1))
            };

            let margin = if do_prefetch {
                1.0 // Handle possible rounding errors in the syncing of the scroll offsets
            } else {
                0.0
            };

            row_idx_at(viewport.min.y - margin)..row_idx_at(viewport.max.y + margin) + 1
        };

        if do_prefetch {
            self.table_delegate.prepare(&PrefetchInfo {
                num_sticky_columns: self.table.num_sticky_cols,
                visible_columns: col_range.clone(),
                visible_rows: row_range.clone(),
                table_id: self.id,
            });
            self.has_prefetched = true;
        } else {
            debug_assert!(
                self.has_prefetched,
                "SplitScroll delegate methods called in unexpected order"
            );
        }

        for row_nr in row_range {
            let y_range = self.row_outer_y(ui, row_nr);
            let row_rect =
                Rect::from_x_y_ranges(self.full_rect.x_range(), y_range).translate(-scroll_offset);

            let mut row_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(row_rect)
                    .id_salt(("row", row_nr))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            row_ui.set_min_size(row_rect.size());

            self.paint_row_background(&row_ui, row_nr, row_rect);

            self.table_delegate.row_ui(&mut row_ui, row_nr);

            for col_nr in col_range.clone() {
                let column = &self.table.columns[col_nr];
                let outer_rect = Rect::from_x_y_ranges(self.col_outer_x[col_nr], y_range)
                    .translate(-scroll_offset);

                let mut inner_rect = outer_rect - self.table.style.cell_margin;
                if column.auto_size_this_frame {
                    // Note: we shrink the contents when auto-sizing, but not the clip rect! This is to avoid flicker.
                    inner_rect.max.x = inner_rect.min.x + column.range.min;
                }
                let mut ui_builder = UiBuilder::new()
                    .max_rect(inner_rect)
                    .id_salt((row_nr, col_nr))
                    .layout(egui::Layout::left_to_right(egui::Align::Center));
                if column.auto_size_this_frame {
                    ui_builder = ui_builder.sizing_pass();
                }
                let mut cell_ui = row_ui.new_child(ui_builder);
                cell_ui.shrink_clip_rect(outer_rect);

                self.table_delegate.cell_ui(
                    &mut cell_ui,
                    &CellInfo {
                        col_nr,
                        row_nr,
                        table_id: self.id,
                    },
                );

                let width = &mut self.max_column_widths[col_nr];
                *width = width.max(cell_ui.min_size().x);
            }
        }

        // Save column lines for later interaction:
        for col_nr in col_range {
            if self.table.columns[col_nr].resizable {
                update(
                    &mut self.visible_column_lines,
                    col_nr,
                    ColumnResizer {
                        scroll_offset,
                        top: self.scroll_content_rect.top(),
                    },
                );
            }
        }
    }
}

impl SplitScrollDelegate for TableSplitScrollDelegate<'_> {
    // First to be called
    fn right_bottom_ui(&mut self, ui: &mut Ui, scroll_offset: Vec2) {
        if self.table.scroll_to_columns.is_some() || self.table.scroll_to_rows.is_some() {
            let mut target_rect = ui.clip_rect(); // no scrolling
            let mut target_align = None;

            // The scrolling columns and rows start at `ui.min_rect().min`:
            let scroll_content_min = self.scroll_content_rect.min;
            let to_ui = ui.min_rect().min - scroll_content_min;

            // We subtract the sticky size from the min of the target rect, so that when
            // `scroll_to_rect` aligns the target to the left or top of the view, it ends up
            // next to the sticky columns or the header, and not behind them.
            let sticky_size = scroll_content_min - self.full_rect.min;

            if let Some((column_range, align)) = &self.table.scroll_to_columns {
                let first = self.col_outer_x[*column_range.start()];
                let last = self.col_outer_x[*column_range.end()];
                target_rect.min.x = first.min + to_ui.x - sticky_size.x;
                target_rect.max.x = last.max + to_ui.x;
                target_align = target_align.or(*align);
            }

            if let Some((row_range, align)) = &self.table.scroll_to_rows {
                let first = self.row_outer_y(ui, *row_range.start());
                let last = self.row_outer_y(ui, *row_range.end());
                target_rect.min.y = first.min + to_ui.y - sticky_size.y;
                target_rect.max.y = last.max + to_ui.y;
                target_align = target_align.or(*align);
            }

            ui.scroll_to_rect(target_rect, target_align);
        }

        self.region_ui(ui, scroll_offset, self.scrolling_columns(), true);
    }

    // We show the whole header in `top_ui`, because a header group can span
    // both the sticky and the scrolling columns.
    fn top_ui(&mut self, ui: &mut Ui, scroll_offset: Vec2) {
        self.header_ui(ui, scroll_offset);
    }

    fn left_bottom_ui(&mut self, ui: &mut Ui, scroll_offset: Vec2) {
        self.region_ui(ui, scroll_offset, self.sticky_columns(), false);
    }

    fn finish(&mut self, ui: &mut Ui) {
        // Paint column resize lines

        for (col_nr, ColumnResizer { scroll_offset, top }) in &self.visible_column_lines {
            let col_nr = *col_nr;
            let Some(column) = self.table.columns.get(col_nr) else {
                continue;
            };
            if !column.resizable {
                continue;
            }

            let column_id = column.id_for(col_nr);
            let used_width = column.range.clamp(self.max_column_widths[col_nr]);

            let column_state = self
                .state
                .columns
                .entry(column_id)
                .or_insert_with(|| ColumnState::new(column.current));
            let column_width = &mut column_state.width;

            let layout_width = *column_width; // Width used when computing col_outer_x

            if ui.is_sizing_pass() || column.auto_size_this_frame {
                // Shrink to fit the widest element in the column:
                *column_width = used_width;
            } else {
                // Grow to fit the widest element in the column:
                *column_width = column_width.max(used_width);
            }

            let column_resize_id = self.id.with(column.id_for(col_nr)).with("resize");

            // Right side of the column, adjusted for any width change since layout:
            let mut x =
                self.col_outer_x[col_nr].max - scroll_offset.x + (*column_width - layout_width);
            let yrange = Rangef::new(*top, ui.clip_rect().bottom());
            let line_rect = egui::Rect::from_x_y_ranges(x..=x, yrange)
                .expand(ui.style().interaction.resize_grab_radius_side);

            let resize_response =
                ui.interact(line_rect, column_resize_id, egui::Sense::click_and_drag());

            if resize_response.dragged()
                && let Some(pointer) = ui.pointer_latest_pos()
            {
                // Drag-to-resize.
                // TODO: use `ui.intrinsic_size` (once it exist) to prevent
                // resizing below what the content can fit within.
                let new_width = *column_width + pointer.x - x;
                let new_width = column.range.clamp(new_width);
                x += new_width - *column_width;
                *column_width = new_width;

                // The user picked a width, so don't override it once rows arrive.
                column_state.needs_refit = false;
            }

            let dragging_something_else =
                ui.input(|i| i.pointer.any_down() || i.pointer.any_pressed());
            let resize_hover = resize_response.hovered() && !dragging_something_else;

            if resize_hover || resize_response.is_pointer_button_down_on() {
                ui.set_cursor_icon(egui::CursorIcon::ResizeColumn);
            }

            let stroke = ui.resize_line_stroke(
                resize_response.id,
                egui::HighlightState::new(
                    resize_hover,
                    resize_response.is_pointer_button_down_on(),
                ),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );

            ui.painter().vline(x, yrange, stroke);
        }
    }
}

/// Returns the index of the first element that returns `true` using binary search.
fn partition_point(range: RangeInclusive<u64>, second_partition: impl Fn(u64) -> bool) -> u64 {
    let mut min = *range.start();
    let mut max = *range.end();

    debug_assert!(min < max, "Bad call to partition_point");

    while min < max {
        let mid = min + (max - min) / 2;

        if second_partition(mid) {
            max = mid;
        } else {
            min = mid + 1;
        }
    }

    min
}

#[cfg(test)]
mod tests {
    use crate::table::partition_point;

    #[test]
    fn test_partition_point() {
        assert_eq!(partition_point(0..=17, |i| 8 <= i), 8);
        assert_eq!(partition_point(0..=17, |i| 9 <= i), 9);
        assert_eq!(partition_point(10..=17, |_| true), 10);
        assert_eq!(partition_point(10..=17, |_| false), 17);
    }
}
