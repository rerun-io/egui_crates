//! [`Table::show_with_output`] says how far the table is scrolled.

use egui_kittest::Harness;
use egui_table::{CellInfo, Column, HeaderCellInfo, HeaderRow, Table, TableDelegate};

const NUM_ROWS: u64 = 1000;
const NUM_COLUMNS: usize = 20;
const COLUMN_WIDTH: f32 = 100.0;

/// The row and column scrolled to.
const TARGET: (u64, usize) = (100, 5);

#[derive(Default)]
struct State {
    scroll_to: Option<(u64, usize)>,
    scroll_offset: Option<egui::Vec2>,

    /// The top left corner of the inner rect of each body cell drawn in the last frame.
    cell_mins: Vec<((u64, usize), egui::Pos2)>,
}

struct Delegate<'a> {
    cell_mins: &'a mut Vec<((u64, usize), egui::Pos2)>,
}

impl TableDelegate for Delegate<'_> {
    fn header_cell_ui(&mut self, ui: &mut egui::Ui, _cell: &HeaderCellInfo) {
        ui.label("H");
    }

    fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &CellInfo) {
        self.cell_mins
            .push(((cell.row_nr, cell.col_nr), ui.max_rect().min));
    }
}

fn harness(size: egui::Vec2, scroll_to: Option<(u64, usize)>) -> Harness<'static, State> {
    Harness::builder().with_size(size).build_ui_state(
        |ui, state: &mut State| {
            ui.style_mut().scroll_animation = egui::style::ScrollAnimation::none();
            state.cell_mins.clear();
            let mut table = Table::new()
                .id_salt("table")
                .num_rows(NUM_ROWS)
                .columns(vec![
                    Column::new(COLUMN_WIDTH).resizable(false);
                    NUM_COLUMNS
                ])
                .num_sticky_cols(1)
                .headers([HeaderRow::new(20.0)]);
            if let Some((row, column)) = state.scroll_to {
                table = table
                    .scroll_to_row(row, Some(egui::Align::TOP))
                    .scroll_to_column(column, Some(egui::Align::LEFT));
            }
            let output = table.show_with_output(
                ui,
                &mut Delegate {
                    cell_mins: &mut state.cell_mins,
                },
            );
            state.scroll_offset = Some(output.scroll_offset);
        },
        State {
            scroll_to,
            ..Default::default()
        },
    )
}

#[test]
fn not_scrolled() {
    let mut harness = harness(egui::vec2(800.0, 400.0), None);
    harness.run();
    assert_eq!(
        harness.state().scroll_offset,
        Some(egui::Vec2::ZERO),
        "A new table is not scrolled"
    );
}

#[test]
fn scrolled_to_a_cell() {
    let mut scrolled = harness(egui::vec2(800.0, 400.0), Some(TARGET));
    // Scrolling to a cell every frame keeps asking for another frame, so it never settles.
    scrolled.run_steps(5);
    let scrolled = scrolled.state();
    let scroll_offset = scrolled.scroll_offset.expect("the table was shown");
    assert!(
        0.0 < scroll_offset.x && 0.0 < scroll_offset.y,
        "Scrolled by {scroll_offset:?}"
    );
    assert!(
        scrolled.cell_mins.iter().any(|(cell, _)| *cell == TARGET),
        "The cell scrolled to is drawn"
    );

    // The same table, large enough to show the same cells without scrolling:
    let mut unscrolled = harness(egui::vec2(3000.0, 5000.0), None);
    unscrolled.run();
    let unscrolled = unscrolled.state();
    assert_eq!(
        unscrolled.scroll_offset,
        Some(egui::Vec2::ZERO),
        "Not scrolled"
    );

    // Each scrolling cell is where it is unscrolled, minus the offset:
    let mut num_cells = 0;
    for &((row_nr, col_nr), min) in &scrolled.cell_mins {
        if col_nr == 0 {
            continue; // Sticky
        }
        let (_, unscrolled_min) = unscrolled
            .cell_mins
            .iter()
            .find(|(cell, _)| *cell == (row_nr, col_nr))
            .expect("the large table shows the cell");
        assert!(
            (*unscrolled_min - scroll_offset - min).length() < 0.01,
            "Cell {row_nr}, {col_nr} is at {min:?}, not at {:?}",
            *unscrolled_min - scroll_offset
        );
        num_cells += 1;
    }
    assert_ne!(num_cells, 0, "Some scrolling cells are visible");
}
