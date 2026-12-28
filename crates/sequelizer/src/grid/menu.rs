//! The grid's right-click menu and "Copy as": the selected cells written
//! as CSV, tab-separated, JSON lines, a Markdown table, or (for a table's
//! rows) one SQL INSERT.

use std::borrow::Cow;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, InteractiveElement as _, IntoElement, MouseDownEvent,
    ParentElement as _, Pixels, Point, StatefulInteractiveElement as _, Window, anchored, deferred,
    prelude::FluentBuilder as _,
};
use sequelizer_engine::export::{Format, Writer, names_apart};
use sequelizer_engine::filter::Family;
use sequelizer_engine::result::{Cell, ResultColumn};

use super::cache::Sorted;
use super::selection::{self, Selection};
use super::{ResultEvent, ResultGrid, Rows, Source, State};
use crate::db::Order;
use crate::theme::Palette;
use crate::ui::{menu_panel, menu_row, menu_rule};
use crate::units;

/// The table rows are read from, and each column's name and kind.
pub type ExportSource = (
    std::sync::Arc<crate::db::TableSource>,
    std::sync::Arc<[(Box<str>, sequelizer_engine::export::Kind)]>,
);

/// A menu that is open, and where.
#[derive(Debug, Clone, Copy)]
pub(super) struct Menu {
    at: Point<Pixels>,
    /// The column whose heading it is on; none on the cells.
    heading: Option<usize>,
}

impl Menu {
    pub(super) const fn on_cells(at: Point<Pixels>) -> Self {
        Self { at, heading: None }
    }
}

/// What a filter asked for on a cell or a heading keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Narrowing {
    /// The rows that hold the same.
    To(Box<str>, Option<Box<str>>),
    /// Those that hold something else.
    Without(Box<str>, Option<Box<str>>),
    /// To be said: the filter is opened on this column.
    By(Box<str>),
}

/// The most of a value a menu's row says, in characters.
const SAID: usize = 24;

/// `value` as a menu's row says it: its first line, cut short.
fn said(value: &str) -> String {
    let line = value.lines().next().unwrap_or_default();
    if line.chars().nth(SAID).is_none() && line.len() == value.len() {
        return if line.trim().is_empty() {
            format!("“{line}”")
        } else {
            line.to_owned()
        };
    }
    let kept: String = line.chars().take(SAID).collect();
    format!("{kept}…")
}

/// What a column's two orders are called, the lowest first and the highest.
fn orders(column: &ResultColumn) -> (&'static str, &'static str) {
    match Family::of(&column.type_name) {
        Family::Time => ("Oldest first", "Newest first"),
        Family::Text => ("A to Z", "Z to A"),
        _ if column.numeric => ("Lowest first", "Highest first"),
        _ => ("In order", "In reverse"),
    }
}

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
            let is_own = |c: &&ResultColumn| {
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
            order: None,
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
        let heading = rows.layout.as_ref();
        let heading = heading.and_then(|layout| layout.header_hit(event.position, rows.scroll));
        if heading.is_some() {
            self.telling = None;
            self.menu = Some(Menu {
                at: event.position,
                heading,
            });
            cx.notify();
            return;
        }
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
        self.menu = Some(Menu::on_cells(event.position));
        cx.notify();
    }

    /// A click on a column's header selects every row of it, and puts the
    /// rows in its order; with shift, every column from the
    /// selection's to it is selected, and with ⌘ it alone, in no order.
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
        // What it means is in its menu: a card would lie over the rows as
        // they come in their new order.
        if !extend && !event.modifiers.platform {
            let next = match self.sorted_by(column) {
                None => Some(false),
                Some(false) => Some(true),
                Some(true) => None,
            };
            self.sort_by(column, next, cx);
        }
        true
    }

    /// Whether the rows are in `column`'s order, and then if the highest
    /// comes first.
    pub(super) fn sorted_by(&self, column: usize) -> Option<bool> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        if let Some(order) = self.order() {
            let named = rows.columns.get(column)?;
            return (named.name == order.column).then_some(order.descending);
        }
        let sorted = rows.pages.sorted()?;
        (sorted.column == column).then_some(sorted.descending)
    }

    /// Puts the rows in `column`'s order, the highest first where
    /// `descending`, or in their own again with none: a table's are read
    /// again so, all of them; a statement's are put in order here, once
    /// every one is held.
    fn sort_by(&mut self, column: usize, descending: Option<bool>, cx: &mut Context<Self>) {
        let is_table = self.is_table();
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(of) = rows.columns.get(column) else {
            return;
        };
        if is_table {
            cx.emit(ResultEvent::Order(descending.map(|descending| Order {
                // The read's own copy.
                column: of.name.clone(),
                descending,
            })));
            return;
        }
        let by = descending.map(|descending| (Sorted { column, descending }, of.numeric));
        if rows.pages.sort(by) {
            rows.scroll.y = gpui::px(0.);
            rows.selection = None;
            rows.note = None;
        } else {
            rows.note = Some(
                format!(
                    "Too long to sort here: end the query with ORDER BY {} and run it",
                    of.name
                )
                .into(),
            );
        }
        cx.emit(ResultEvent::Changed);
        cx.notify();
    }

    /// The filters the picked cell offers: its rows, or all but them. None
    /// where its value isn't held whole, or its type has no equals.
    fn narrowings(&self) -> Option<[(&'static str, String, Narrowing); 2]> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let head = rows.selection.filter(Selection::is_one_cell)?.head();
        let column = rows.columns.get(head.column)?;
        if !self.is_table() || Family::of(&column.type_name) == Family::Json {
            return None;
        }
        let (page, within) = rows.pages.row(head.row)?;
        let value = match page.cell(within, head.column)? {
            Cell::Text { cut: true, .. } => return None,
            Cell::Text { text, cut: false } => Some(text),
            Cell::Null => None,
        };
        let words = value.map_or_else(|| "NULL".to_owned(), said);
        // The filter's own copies: it outlives this page.
        let of = || (column.name.clone(), value.map(Box::from));
        let ((to, same), (without, other)) = (of(), of());
        Some([
            (
                "menu-only",
                format!("Only {words}"),
                Narrowing::To(to, same),
            ),
            (
                "menu-without",
                format!("All but {words}"),
                Narrowing::Without(without, other),
            ),
        ])
    }

    /// A heading's menu: the orders its rows can be in, a filter on it, and
    /// what it means.
    fn heading_menu(&self, column: usize, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let of = rows.columns.get(column)?;
        let now = self.sorted_by(column);
        let row = |id: &'static str, label: String| {
            menu_row(id, label, None, true, palette).debug_selector(move || id.to_owned())
        };
        let order = |id: &'static str, label: &str, to: Option<bool>| {
            let label = if now.is_some() && to == now {
                format!("{label} ✓")
            } else {
                label.to_owned()
            };
            row(id, label).on_click(cx.listener(move |grid, _, _, cx| {
                grid.menu = None;
                grid.sort_by(column, to, cx);
                cx.notify();
            }))
        };
        let (up, down) = orders(of);
        let filter = self.is_table().then(|| {
            // The event's own copy.
            let name = of.name.clone();
            row("heading-filter", format!("Filter by {}…", said(&of.name))).on_click(cx.listener(
                move |grid, _, _, cx| {
                    grid.menu = None;
                    cx.emit(ResultEvent::Narrow(Narrowing::By(name.clone())));
                    cx.notify();
                },
            ))
        });
        let means = self.told_of(column).map(|_| {
            row("heading-means", "What it means".to_owned()).on_click(cx.listener(
                move |grid, _, _, cx| {
                    grid.menu = None;
                    grid.telling = Some(column);
                    cx.notify();
                },
            ))
        });
        let select = row("heading-select", "Select the column".to_owned()).on_click(cx.listener(
            move |grid, _, _, cx| {
                grid.menu = None;
                grid.select_column(column, cx);
            },
        ));
        Some(
            menu_panel(palette)
                .child(order("heading-up", up, Some(false)))
                .child(order("heading-down", down, Some(true)))
                .children(now.map(|_| order("heading-own", "As it was", None)))
                .child(menu_rule(palette))
                .children(filter)
                .child(select)
                .children(means),
        )
    }

    fn select_column(&mut self, column: usize, cx: &mut Context<Self>) {
        let State::Rows(rows) = &self.state else {
            return;
        };
        // The column's last row is chosen with it, not gone to.
        let scroll = rows.scroll;
        self.select(cx, |_, bounds| Some(Selection::column(column, bounds)));
        if let State::Rows(rows) = &mut self.state {
            rows.scroll = scroll;
        }
    }

    /// The menu, where it was opened.
    pub(super) fn menu_overlay(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.menu?;
        let panel = match menu.heading {
            Some(column) => self.heading_menu(column, palette, cx)?,
            None => self.cells_menu(palette, cx),
        };
        let panel = panel
            .id("grid-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|grid, _, _, cx| {
                grid.menu = None;
                cx.notify();
            }));
        Some(
            deferred(anchored().position(menu.at).snap_to_window().child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// The cells' menu: a filter on the one picked, and copying.
    fn cells_menu(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let copy = |id: &'static str, label: &'static str, how: CopyAs| {
            menu_row(id, label, None, true, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |grid, _, _, cx| grid.copy_as(how, cx)))
        };
        let editable = !self.editable.columns.is_empty();
        let narrow = self.narrowings().map(|both| {
            both.map(|(id, label, to)| {
                menu_row(id, label, None, true, palette)
                    .debug_selector(move || id.to_owned())
                    .on_click(cx.listener(move |grid, _, _, cx| {
                        grid.menu = None;
                        // The event's own copy.
                        cx.emit(ResultEvent::Narrow(to.clone()));
                        cx.notify();
                    }))
            })
        });
        menu_panel(palette)
            .when_some(narrow, |d, both| d.children(both).child(menu_rule(palette)))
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
            }))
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
