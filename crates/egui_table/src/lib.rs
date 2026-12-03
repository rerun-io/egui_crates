//! Table viewer for [egui](https://www.egui.rs/).
//!
//! See [`Table`].

pub mod columns;
mod split_scroll;
mod table;

pub use columns::Column;
pub use split_scroll::{SplitScroll, SplitScrollDelegate};
pub use table::{
    AutoSizeMode, CellInfo, ColumnState, HeaderCellInfo, HeaderRow, PrefetchInfo, RowCellInfo,
    Table, TableDelegate, TableState,
};
