use demo::DemoApp;
use egui_kittest::kittest::Queryable as _;
use egui_kittest::{Harness, SnapshotResults};

#[test]
pub fn table_snapshot() {
    let mut results = SnapshotResults::new();

    let mut harness = Harness::builder().build_eframe(|cc| DemoApp::new(cc));
    results.add(harness.try_snapshot("table_demo"));

    harness.get_by_label("Scroll").click();
    harness.run();

    results.add(harness.try_snapshot("scroll_demo"));
}

/// A table that uses every field of [`egui::style::TableStyle`].
#[test]
pub fn table_style_snapshot() {
    use egui::Color32;

    struct Delegate;

    impl egui_table::TableDelegate for Delegate {
        fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::HeaderCellInfo) {
            ui.strong(["Name", "Kind", "Size"][cell.group_index]);
        }

        fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::CellInfo) {
            let egui_table::CellInfo { row_nr, col_nr, .. } = *cell;
            ui.label(match col_nr {
                0 => format!("row {row_nr}"),
                1 => "file".to_owned(),
                _ => "42 kB".to_owned(),
            });
        }

        fn is_row_selected(&self, row_nr: u64) -> bool {
            row_nr == 2
        }
    }

    let mut harness = Harness::builder()
        .with_size(egui::vec2(180.0, 160.0))
        .with_pixels_per_point(2.0)
        .build_ui(|ui| {
            let table = &mut ui.visuals_mut().table;
            table.header_fill = Color32::from_rgb(40, 40, 80);
            table.selected_row_fill = Some(Color32::from_rgb(0, 80, 0));

            egui::Frame::new().inner_margin(8).show(ui, |ui| {
                egui_table::Table::new()
                    .num_rows(4)
                    .columns(vec![egui_table::Column::new(49.0).resizable(false); 3])
                    .headers([egui_table::HeaderRow::new(20.0)])
                    .show(ui, &mut Delegate);
            });
        });
    harness.run();
    harness.snapshot("table_style");
}

/// A resize line is highlighted as active from the moment it is pressed,
/// before egui knows whether the press is a click or a drag.
#[test]
pub fn pressed_resize_line_is_active() {
    use std::{cell::Cell, rc::Rc};

    const ACTIVE: egui::Color32 = egui::Color32::RED;

    struct Delegate;

    impl egui_table::TableDelegate for Delegate {
        fn header_cell_ui(&mut self, _ui: &mut egui::Ui, _cell: &egui_table::HeaderCellInfo) {}

        fn cell_ui(&mut self, _ui: &mut egui::Ui, _cell: &egui_table::CellInfo) {}
    }

    let line_pos = Rc::new(Cell::new(egui::Pos2::ZERO));
    let mut harness = Harness::builder()
        .with_size(egui::vec2(200.0, 100.0))
        .build_ui({
            let line_pos = Rc::clone(&line_pos);
            move |ui| {
                // 2 wide, so that it covers whole pixels:
                ui.visuals_mut().widgets.active.fg_stroke = egui::Stroke::new(2.0, ACTIVE);

                // On the resize line after the first column:
                line_pos.set(ui.cursor().min + egui::vec2(50.0, 30.0));

                egui_table::Table::new()
                    .num_rows(3)
                    .columns(vec![egui_table::Column::new(50.0).range(50.0..=50.0); 2])
                    .show(ui, &mut Delegate);
            }
        });
    harness.run();

    let line_pos = line_pos.get();
    harness.hover_at(line_pos);
    harness.event(egui::Event::PointerButton {
        pos: line_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    harness.run();

    // Above the pointer, which the harness also paints:
    let pixel_pos = line_pos - egui::vec2(0.0, 6.0);
    let image = harness.render().expect("failed to render");
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pixel = image.get_pixel(pixel_pos.x as u32, pixel_pos.y as u32);
    assert_eq!(pixel.0, ACTIVE.to_array());
}
