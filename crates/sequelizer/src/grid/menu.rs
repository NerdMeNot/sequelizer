//! The grid's right-click menu and "Copy as": the selected cells written
//! as CSV, tab-separated, JSON lines, a Markdown table, or (for a table's
//! rows) one SQL INSERT.

use std::borrow::Cow;

use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement as _, IntoElement, MouseDownEvent,
    ParentElement as _, Pixels, Point, StatefulInteractiveElement as _, Window, anchored, deferred,
    prelude::FluentBuilder as _,
};
use sequelizer_engine::export::{Format, Writer, names_apart};
use sequelizer_engine::result::Cell;

use super::selection::{self, Selection};
use super::{ResultEvent, ResultGrid, Rows, Source, State};
use crate::theme::Palette;
use crate::ui::{menu_panel, menu_row, menu_rule};
use crate::units;

/// The table rows are read from, and each column's name and kind.
pub type ExportSource = (
    std::sync::Arc<crate::db::TableSource>,
    std::sync::Arc<[(Box<str>, sequelizer_engine::export::Kind)]>,
);

/// What the selected cells are copied as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAs {
    Text(Format),
    /// One INSERT into the table the rows were read from.
    Insert,
}

/// The selected rows' values, borrowed from the pages held, and how many
/// were cut; or how many selected rows are not held.
type Selected<'a> = (Vec<Vec<Option<&'a str>>>, u64);

fn selected(rows: &Rows, selection: Selection) -> Result<Selected<'_>, u64> {
    let columns = selection.columns(rows.columns.len());
    let missing = selection
        .rows()
        .filter(|row| rows.pages.row(*row).is_none())
        .count();
    if missing > 0 {
        return Err(u64::try_from(missing).unwrap_or(u64::MAX));
    }
    let mut cut = 0;
    let values = selection
        .rows()
        .filter_map(|row| rows.pages.row(row))
        .map(|(page, within)| {
            columns
                .clone()
                .map(|column| match page.cell(within, column) {
                    Some(Cell::Text { text, cut: was_cut }) => {
                        cut += u64::from(was_cut);
                        Some(text)
                    }
                    Some(Cell::Null) | None => None,
                })
                .collect()
        })
        .collect();
    Ok((values, cut))
}

/// The selection written as `how`, or how many selected rows are not held.
fn written(rows: &Rows, selection: Selection, how: CopyAs) -> Result<(String, u64), u64> {
    let (values, cut) = selected(rows, selection)?;
    let columns: Vec<_> = selection
        .columns(rows.columns.len())
        .filter_map(|c| rows.columns.get(c))
        .collect();
    let text = match how {
        CopyAs::Text(format) => {
            let names = columns.iter().map(|c| &*c.name);
            let names = if format == Format::JsonLines {
                names_apart(names)
            } else {
                names.map(Cow::Borrowed).collect()
            };
            let kinds: Vec<_> = names
                .iter()
                .zip(&columns)
                .map(|(name, c)| (&**name, sequelizer_engine::result::kind(c)))
                .collect();
            let writer = Writer {
                format,
                columns: &kinds,
            };
            let mut out = String::new();
            writer.header(&mut out);
            for row in &values {
                writer.row(row, &mut out);
            }
            out
        }
        CopyAs::Insert => {
            let Source::Keyset(keyset) = &rows.source else {
                return Ok((String::new(), 0));
            };
            // A member of a JSON column is no column to put a value in.
            let is_own = |c: &&sequelizer_engine::result::ResultColumn| {
                let members = &keyset.table.members;
                !members.iter().any(|member| member.name == c.name)
            };
            let kept: Vec<bool> = columns.iter().map(is_own).collect();
            let own = columns.iter().filter(|c| is_own(c));
            let names: Vec<_> = own.copied().collect();
            let values: Vec<Vec<_>> = values
                .iter()
                .map(|row| {
                    let kept = row.iter().zip(&kept).filter(|(_, own)| **own);
                    kept.map(|(value, _)| *value).collect()
                })
                .collect();
            crate::db::insert_rows(
                keyset.table.dialect,
                (&keyset.table.schema, &keyset.table.name),
                &names,
                &values,
            )
        }
    };
    Ok((text, cut))
}

impl ResultGrid {
    /// Copies the selected cells written as `how`, saying so in the header.
    pub fn copy_as(&mut self, how: CopyAs, cx: &mut Context<Self>) {
        self.menu = None;
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        // Nothing selected: every row read so far.
        let bounds = selection::Bounds {
            rows: rows.pages.extent(),
            columns: rows.columns.len(),
        };
        if bounds.rows == 0 || bounds.columns == 0 {
            return;
        }
        let selection = rows.selection.unwrap_or_else(|| Selection::all(bounds));
        let name = match how {
            CopyAs::Text(format) => format.name(),
            CopyAs::Insert => "SQL INSERT",
        };
        let note = match written(rows, selection, how) {
            // Run elsewhere, it would put in less than is here.
            Ok((_, cut)) if cut > 0 && how == CopyAs::Insert => format!(
                "Not copied: {} too long to be here whole. Export the rows as INSERT instead",
                units::count(cut, "value is", "values are")
            ),
            Ok((text, cut)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                let what = format!(
                    "Copied {} as {name}",
                    units::count(selection.row_count(), "row", "rows")
                );
                match cut {
                    0 => what,
                    n => format!(
                        "{what}; {} over {} KB cut",
                        units::count(n, "value", "values"),
                        sequelizer_engine::result::CELL_LIMIT / 1024
                    ),
                }
            }
            Err(missing) => format!(
                "Not copied: {} not read yet. Select fewer, or scroll through them first",
                units::count(missing, "selected row is", "selected rows are")
            ),
        };
        rows.note = Some(note.into());
        cx.emit(ResultEvent::Changed);
        cx.notify();
    }

    /// The table the rows are read from, and each column's name and kind:
    /// what an export reads.
    pub fn export_source(&self, how: sequelizer_engine::rows::Export) -> Option<ExportSource> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let Source::Keyset(keyset) = &rows.source else {
            return None;
        };
        let columns = rows
            .columns
            .iter()
            // The export's own names: it outlives this read of the rows.
            .map(|c| (c.name.clone(), sequelizer_engine::result::kind(c)))
            .collect();
        let table = &keyset.table;
        if how != sequelizer_engine::rows::Export::Insert || table.members.is_empty() {
            return Some((std::sync::Arc::clone(table), columns));
        }
        // A member of a JSON column is no column to put a value in.
        let members = &table.members;
        let columns = columns
            .iter()
            .filter(|(name, _)| !members.iter().any(|member| member.name == *name))
            .cloned()
            .collect();
        let table = crate::db::TableSource {
            members: Box::default(),
            // The export's own: the grid goes on with the other.
            ..crate::db::TableSource::clone(table)
        };
        Some((std::sync::Arc::new(table), columns))
    }

    /// The rows are a table's, so they can be copied as an INSERT into it.
    pub fn is_table(&self) -> bool {
        matches!(&self.state, State::Rows(rows) if matches!(rows.source, Source::Keyset(_)))
    }

    /// A right-click: the cell under it is selected unless it already is,
    /// and the menu opens there.
    pub(super) fn open_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if self.editing.is_some() {
            self.finish_edit(true, window, cx);
        }
        let State::Rows(rows) = &self.state else {
            return;
        };
        let columns = rows.columns.len();
        let Some(cell) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.hit(event.position, rows.scroll, rows.span()))
        else {
            return;
        };
        if !rows.selection.is_some_and(|s| s.contains(cell, columns)) {
            self.select(cx, |_, _| Some(Selection::at(cell)));
        }
        self.menu = Some(event.position);
        cx.notify();
    }

    /// A click on a column's header selects every row of it; with shift,
    /// every column from the selection's to it.
    pub(super) fn header_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let State::Rows(rows) = &self.state else {
            return false;
        };
        let Some(column) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.header_hit(event.position, rows.scroll))
        else {
            return false;
        };
        let extend = event.modifiers.shift;
        // The column's last row is chosen with it, not gone to.
        let scroll = rows.scroll;
        self.select(cx, |selection, bounds| match selection {
            Some(s) if extend => Some(Selection::column(s.head().column, bounds).extended_to(
                selection::At {
                    row: bounds.rows.saturating_sub(1),
                    column,
                },
            )),
            _ => Some(Selection::column(column, bounds)),
        });
        if let State::Rows(rows) = &mut self.state {
            rows.scroll = scroll;
        }
        // What the column means, where anyone said.
        self.telling = (!extend && self.told_of(column).is_some()).then_some(column);
        true
    }

    /// The menu, where it was opened.
    pub(super) fn menu_overlay(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let at: Point<Pixels> = self.menu?;
        let copy = |id: &'static str, label: &'static str, how: CopyAs| {
            menu_row(id, label, None, true, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |grid, _, _, cx| grid.copy_as(how, cx)))
        };
        let editable = !self.editable.columns.is_empty();
        let panel = menu_panel(palette)
            .id("grid-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|grid, _, _, cx| {
                grid.menu = None;
                cx.notify();
            }))
            .child(
                menu_row("menu-copy", "Copy", Some("⌘C"), true, palette).on_click(cx.listener(
                    |grid, _, _, cx| {
                        grid.menu = None;
                        grid.copy(false, cx);
                    },
                )),
            )
            .child(
                menu_row(
                    "menu-copy-names",
                    "Copy with column names",
                    Some("⇧⌘C"),
                    true,
                    palette,
                )
                .on_click(cx.listener(|grid, _, _, cx| {
                    grid.menu = None;
                    grid.copy(true, cx);
                })),
            )
            .child(
                menu_row(
                    "menu-beside",
                    "Read it beside the rows",
                    Some("⌥Space"),
                    true,
                    palette,
                )
                .on_click(cx.listener(|grid, _, _, cx| {
                    grid.menu = None;
                    cx.emit(ResultEvent::Beside);
                })),
            )
            .child(menu_rule(palette))
            .child(copy("menu-csv", "Copy as CSV", CopyAs::Text(Format::Csv)))
            .child(copy("menu-tsv", "Copy as TSV", CopyAs::Text(Format::Tsv)))
            .child(copy(
                "menu-json",
                "Copy as JSON lines",
                CopyAs::Text(Format::JsonLines),
            ))
            .child(copy(
                "menu-markdown",
                "Copy as Markdown",
                CopyAs::Text(Format::Markdown),
            ))
            .children(
                self.is_table()
                    .then(|| copy("menu-insert", "Copy as SQL INSERT", CopyAs::Insert)),
            )
            .when(editable || self.editable.delete, |d| {
                d.child(menu_rule(palette))
            })
            .children(editable.then(|| {
                menu_row("menu-null", "Set to NULL", Some("⌫"), true, palette)
                    .debug_selector(|| "menu-null".to_owned())
                    .on_click(cx.listener(|grid, _, _, cx| {
                        grid.menu = None;
                        grid.set_null(cx);
                    }))
            }))
            .children(self.editable.delete.then(|| {
                menu_row("menu-delete", "Delete rows", Some("⌘⌫"), true, palette)
                    .debug_selector(|| "menu-delete".to_owned())
                    .on_click(cx.listener(|grid, _, _, cx| {
                        grid.menu = None;
                        grid.toggle_delete(cx);
                    }))
            }));
        Some(
            deferred(anchored().position(at).snap_to_window().child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl ResultGrid {
    /// The middle of the cell at `row` and `column` in the window, and of
    /// its column's header.
    pub fn centres(&self, row: u64, column: usize) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let layout = rows.layout.as_ref()?;
        let cell = layout.cell_bounds(selection::At { row, column }, rows.scroll);
        let top = layout.cell_bounds(selection::At { row: 0, column }, rows.scroll);
        let header = gpui::point(cell.center().x, top.origin.y - gpui::px(14.));
        Some((cell.center(), header))
    }

    /// The selection's first and last row and column.
    pub fn selected_span(&self) -> Option<((u64, u64), (usize, usize))> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let selection = rows.selection?;
        let (r, c) = (selection.rows(), selection.columns(rows.columns.len()));
        Some(((*r.start(), *r.end()), (*c.start(), *c.end())))
    }

    pub const fn menu_is_open(&self) -> bool {
        self.menu.is_some()
    }

    /// The scroll bar running down, if drawn: its track and thumb.
    pub fn down_bar(&self) -> Option<(gpui::Bounds<Pixels>, gpui::Bounds<Pixels>)> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let bar = rows.layout.as_ref()?.bar(super::element::Axis::Down)?;
        Some((bar.track, bar.thumb))
    }

    /// How far down the rows are scrolled.
    pub fn scrolled(&self) -> Option<Pixels> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        Some(rows.scroll.y)
    }
}
