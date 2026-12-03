//! With [`Table::ui_per_cell`] off, the delegate draws each row's cells in the row's `Ui`.

use egui_kittest::Harness;
use egui_table::{
    CellInfo, Column, HeaderCellInfo, HeaderRow, RowCellInfo, Table, TableDelegate, TableState,
};

const NUM_COLUMNS: usize = 3;
const COLUMN_WIDTH: f32 = 100.0;

/// A cell given to `row_cells_ui`: its column, inner rect, and outer rect.
type RowCell = (usize, egui::Rect, egui::Rect);

/// What the delegate was asked to draw in one pass.
#[derive(Clone, Default)]
struct Calls {
    /// Each call to `cell_ui`: the cell, and its `Ui`'s scope id and max rect.
    cell_uis: Vec<(u64, usize, egui::Id, egui::Rect)>,

    /// Each call to `row_cells_ui`: the row, and the columns and rects of its cells.
    row_cells_uis: Vec<(u64, Vec<RowCell>)>,
}

/// How the table draws the cells, and how the delegate draws them.
#[derive(Clone, Copy)]
enum Mode {
    /// The table's default: a child `Ui` per cell.
    UiPerCell,
    /// `ui_per_cell(false)`, with the default [`TableDelegate::row_cells_ui`].
    DefaultRowCellsUi,
    /// `ui_per_cell(false)`, with a delegate that draws the cells in the row `Ui`.
    OwnRowCellsUi,
}

struct State {
    mode: Mode,

    /// Are the columns resizable, so fitted to their content?
    resizable: bool,

    /// The id of the table.
    table_id: Option<egui::Id>,

    /// The calls of the first pass, when the table is new.
    first_pass: Option<Calls>,

    /// The calls of the last pass.
    calls: Calls,
}

struct Delegate<'a> {
    override_row_cells_ui: bool,
    calls: &'a mut Calls,
}

impl TableDelegate for Delegate<'_> {
    fn header_cell_ui(&mut self, ui: &mut egui::Ui, _cell: &HeaderCellInfo) {
        ui.label("H");
    }

    fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &CellInfo) {
        self.calls
            .cell_uis
            .push((cell.row_nr, cell.col_nr, ui.scope_id(), ui.max_rect()));
        ui.label("cell");
    }

    fn row_cells_ui(&mut self, ui: &mut egui::Ui, row_nr: u64, cells: &[RowCellInfo]) {
        if !self.override_row_cells_ui {
            // The default implementation, as a delegate that only implements `cell_ui` gets.
            struct OnlyCellUi<'b, 'c>(&'b mut Delegate<'c>);
            impl TableDelegate for OnlyCellUi<'_, '_> {
                fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &HeaderCellInfo) {
                    self.0.header_cell_ui(ui, cell);
                }
                fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &CellInfo) {
                    self.0.cell_ui(ui, cell);
                }
            }
            OnlyCellUi(self).row_cells_ui(ui, row_nr, cells);
            return;
        }

        self.calls.row_cells_uis.push((
            row_nr,
            cells
                .iter()
                .map(|cell| {
                    assert_eq!(cell.cell.row_nr, row_nr, "Cells of this row");
                    (cell.cell.col_nr, cell.rect, cell.outer_rect)
                })
                .collect(),
        ));
        for cell in cells {
            ui.painter().text(
                cell.rect.left_center(),
                egui::Align2::LEFT_CENTER,
                "cell",
                egui::FontId::default(),
                egui::Color32::WHITE,
            );
        }
    }
}

fn harness(mode: Mode) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1000.0, 200.0])
        .build_ui_state(
            |ui, state: &mut State| {
                state.calls = Calls::default();
                let table = Table::new()
                    .id_salt("table")
                    .num_rows(100)
                    .columns(vec![
                        Column::new(COLUMN_WIDTH).resizable(state.resizable);
                        NUM_COLUMNS
                    ])
                    .num_sticky_cols(1)
                    .headers([HeaderRow::new(20.0)])
                    .ui_per_cell(matches!(state.mode, Mode::UiPerCell));
                state.table_id = Some(table.get_id(ui));
                table.show(
                    ui,
                    &mut Delegate {
                        override_row_cells_ui: !matches!(state.mode, Mode::DefaultRowCellsUi),
                        calls: &mut state.calls,
                    },
                );
                if state.first_pass.is_none() {
                    state.first_pass = Some(state.calls.clone());
                }
            },
            State {
                mode,
                resizable: false,
                table_id: None,
                first_pass: None,
                calls: Calls::default(),
            },
        )
}

#[test]
fn ui_per_cell_never_calls_row_cells_ui() {
    let mut harness = harness(Mode::UiPerCell);
    harness.run();
    let calls = &harness.state().calls;
    assert_eq!(calls.row_cells_uis.len(), 0, "row_cells_ui is opt-in");
    assert_ne!(calls.cell_uis.len(), 0, "Cells are drawn in cell_ui");
}

#[test]
fn rows_are_drawn_whole_without_ui_per_cell() {
    let mut whole_rows = harness(Mode::OwnRowCellsUi);
    whole_rows.run();
    let calls = &whole_rows.state().calls;
    assert_eq!(calls.cell_uis.len(), 0, "No cell Ui once columns are sized");
    assert_ne!(calls.row_cells_uis.len(), 0, "Rows are drawn whole");

    // Each visible row is drawn twice: its scrolling columns, then its sticky column.
    let (row_nr, scrolling) = &calls.row_cells_uis[0];
    let columns: Vec<usize> = scrolling.iter().map(|(col_nr, ..)| *col_nr).collect();
    assert_eq!(columns, [1, 2], "The scrolling columns");
    let sticky = calls
        .row_cells_uis
        .iter()
        .find(|(other_row, cells)| other_row == row_nr && cells[0].0 == 0)
        .expect("the sticky column is drawn too");
    assert_eq!(sticky.1.len(), 1, "One sticky column");

    // The rects are those of the cell `Ui`s with `ui_per_cell(true)`:
    let mut per_cell = harness(Mode::UiPerCell);
    per_cell.run();
    let per_cell = &per_cell.state().calls.cell_uis;
    let cell_margin = egui::Style::default().visuals.table.cell_margin;
    for &(col_nr, rect, outer_rect) in scrolling.iter().chain(&sticky.1) {
        let (.., cell_ui_rect) = per_cell
            .iter()
            .find(|(other_row, other_col, ..)| other_row == row_nr && *other_col == col_nr)
            .expect("the same cells are drawn");
        assert_eq!(rect, *cell_ui_rect, "Column {col_nr} has the inner rect");
        assert_eq!(
            outer_rect,
            rect + cell_margin,
            "Column {col_nr} has the outer rect"
        );
    }
}

#[test]
fn first_frame_measures_with_cell_ui() {
    let mut harness = harness(Mode::OwnRowCellsUi);
    harness.run();
    let calls = harness
        .state()
        .first_pass
        .as_ref()
        .expect("the table was shown");
    assert_eq!(
        calls.row_cells_uis.len(),
        0,
        "The sizing pass measures every cell in a Ui of its own"
    );
    assert_ne!(calls.cell_uis.len(), 0, "Cells are measured in cell_ui");
}

#[test]
fn default_row_cells_ui_matches_ui_per_cell() {
    let mut per_cell = harness(Mode::UiPerCell);
    per_cell.run();
    let mut whole_rows = harness(Mode::DefaultRowCellsUi);
    whole_rows.run();

    let mut per_cell = std::mem::take(&mut per_cell.state_mut().calls.cell_uis);
    let mut whole_rows = std::mem::take(&mut whole_rows.state_mut().calls.cell_uis);
    per_cell.sort_by_key(|(row_nr, col_nr, ..)| (*row_nr, *col_nr));
    whole_rows.sort_by_key(|(row_nr, col_nr, ..)| (*row_nr, *col_nr));
    assert_ne!(per_cell.len(), 0, "Cells are drawn");
    assert_eq!(per_cell, whole_rows, "Same cells, ids and rects");
}

fn fitted_widths(mode: Mode) -> Vec<f32> {
    let mut harness = harness(mode);
    harness.state_mut().resizable = true;
    harness.run();
    let id = harness.state().table_id.expect("the table was shown");
    let state = TableState::load(&harness.ctx, id).expect("the table state is stored");
    (0..NUM_COLUMNS)
        .map(|i| state.columns[&Column::default().id_for(i)].width)
        .collect()
}

#[test]
fn columns_are_fitted_without_ui_per_cell() {
    let fitted = fitted_widths(Mode::UiPerCell);
    assert!(
        fitted.iter().all(|width| *width < COLUMN_WIDTH),
        "The test needs columns that are fitted to their content"
    );
    assert_eq!(
        fitted_widths(Mode::OwnRowCellsUi),
        fitted,
        "Columns are measured with cell_ui"
    );
}
