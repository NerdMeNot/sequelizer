//! Changing a table's rows from the grid: new values typed into cells,
//! cells set to NULL, rows marked to be deleted. Nothing reaches the
//! server here: the changes wait in [`Edits`], drawn over the rows they
//! change, until the person reviews and commits them (or discards them).
//!
//! Edits are kept by each row's key, not its place, so they survive the
//! table being read again through other filters.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable, IntoElement, ParentElement, Pixels,
    Point, SharedString, Styled, Subscription, Window, anchored, deferred, div, point, px, rgb,
};
use sequelizer_engine::edit::Edits;

use super::selection::At;
use super::{ResultEvent, ResultGrid, Source, State};
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::popover_shadow;

/// What the person may change in the table shown, by column name. The
/// default: nothing (a statement's result, or a table the login may only
/// read).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Editable {
    /// Columns that may take a new value.
    pub columns: Box<[Box<str>]>,
    /// Those of them that may be NULL.
    pub nullable: Box<[Box<str>]>,
    /// Rows may be deleted.
    pub delete: bool,
}

/// Why a cell, or a row, can't be changed as asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unchangeable {
    /// The column takes no new value here: the login may not change it,
    /// the server makes it, or the rows aren't a table's read by key.
    Column,
    /// The column may not be NULL.
    NotNull,
    /// The value was cut to fit the page: it can't be edited whole here.
    Cut,
    /// The row is to be deleted.
    Deleted,
    /// The login may not delete rows.
    Delete,
}

/// A cell being typed into.
pub(super) struct CellEdit {
    pub(super) at: At,
    /// The row by its key, the column by its name, and what the row held:
    /// the rows may be read again, in another order, while one is typed.
    key: Box<[Box<str>]>,
    column: Box<str>,
    held: Option<Box<str>>,
    field: Entity<TextField>,
    _events: [Subscription; 2],
}

impl ResultGrid {
    /// What the person may change, for the table read next and now.
    pub fn set_editable(&mut self, editable: Editable, cx: &mut Context<Self>) {
        self.editable = editable;
        cx.notify();
    }

    /// Whether the column is one the person may change.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn can_change(&self, column: &str) -> bool {
        self.columns().is_some() && self.editable.columns.iter().any(|c| **c == *column)
    }

    /// The changes waiting to be committed.
    pub const fn edits(&self) -> &Edits {
        &self.edits
    }

    /// How many changes would be lost with the grid: those waiting to be
    /// committed, and one still being typed.
    pub fn unkept(&self, cx: &gpui::App) -> usize {
        let typed = self.editing.as_ref().is_some_and(|editing| {
            let key: Vec<&str> = editing.key.iter().map(|k| &**k).collect();
            let shown = self.edits.value(&key, &editing.column);
            let shown = shown.unwrap_or(editing.held.as_deref());
            editing.field.read(cx).text() != shown.unwrap_or_default()
        });
        self.edits.counts().edits() + usize::from(typed)
    }

    /// Drops every change, and any cell being typed into.
    pub fn discard_edits(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.edits.clear();
        cx.emit(ResultEvent::Edited);
        cx.notify();
    }

    /// A row's key, by its held page's text: what its edits are kept by.
    fn key_of_row(&self, row: u64) -> Option<Box<[Box<str>]>> {
        match &self.state {
            State::Rows(rows) if matches!(rows.source, Source::Keyset(_)) => self.row_key(row),
            _ => None,
        }
    }

    /// The column's name, if the rows have it.
    fn column_name(&self, column: usize) -> Option<&str> {
        self.columns()?.get(column).map(|c| &*c.name)
    }

    /// Says the cell (or its row) can't be changed as asked: the table's
    /// view explains why, below the cell.
    fn refuse(&self, at: At, why: Unchangeable, cx: &mut Context<Self>) {
        let State::Rows(rows) = &self.state else {
            return;
        };
        let Some(layout) = rows.layout.as_ref() else {
            return;
        };
        cx.emit(ResultEvent::CannotEdit {
            column: at.column,
            why,
            anchor: layout.below(at, rows.scroll),
        });
    }

    /// Makes `SEQUELIZER_DEV_EDIT`'s edits once their rows are held and
    /// drawn: `3:status=cancelled` (rows from 1), `4:note=\N` for NULL,
    /// `5:-` to delete; `;` between them. With `SEQUELIZER_DEV_REVIEW`
    /// set, then opens the review.
    pub(super) fn dev_edit(&mut self, cx: &mut Context<Self>) {
        // SEQUELIZER_DEV_DATA_OPEN=menu right-clicks the third row's
        // third cell, for screenshots. For development, never in normal use.
        if self.menu.is_none()
            && crate::switches::var("SEQUELIZER_DEV_DATA_OPEN").is_ok_and(|v| v == "menu")
            && let State::Rows(rows) = &mut self.state
            && let Some(layout) = rows.layout.as_ref()
            && rows.selection.is_none()
        {
            let at = At { row: 2, column: 2 };
            let bounds = layout.cell_bounds(at, rows.scroll);
            rows.selection = Some(super::selection::Selection::at(at));
            self.menu = Some(super::menu::Menu::on_cells(bounds.center()));
            cx.notify();
        }
        let Some(asked) = self.dev_edits.as_deref() else {
            return;
        };
        let State::Rows(rows) = &self.state else {
            return;
        };
        if rows.layout.is_none() || self.editable.columns.is_empty() {
            return;
        }
        // Copied out of the grid, which the edits change.
        let asked = asked.to_owned();
        self.dev_edits = None;
        for one in asked.split(';') {
            let Some((row, change)) = one.split_once(':') else {
                continue;
            };
            let Some(row) = row.parse::<u64>().ok().and_then(|r| r.checked_sub(1)) else {
                continue;
            };
            let Some(key) = self.key_of_row(row) else {
                continue;
            };
            let key: Vec<&str> = key.iter().map(|k| &**k).collect();
            if change == "-" {
                self.edits.toggle_delete(&key);
                continue;
            }
            let Some((name, value)) = change.split_once('=') else {
                continue;
            };
            let column = self
                .columns()
                .and_then(|columns| columns.iter().position(|c| *c.name == *name));
            let Some(held) = column.and_then(|column| self.cell(row, column)) else {
                continue;
            };
            let held: Option<Box<str>> = held.0.map(Into::into);
            let after = (value != "\\N").then_some(value);
            self.edits.set(&key, name, held.as_deref(), after);
        }
        cx.emit(ResultEvent::Edited);
        if crate::switches::var_os("SEQUELIZER_DEV_REVIEW").is_some() {
            cx.emit(ResultEvent::Review);
        }
        cx.notify();
    }

    /// What the grid is explaining under a cell, for tests.
    #[cfg(test)]
    pub fn explanation(&self) -> Option<&str> {
        self.explained.as_ref().map(|(_, text)| text.as_ref())
    }

    /// Shows `text` below the selected cell until the selection moves.
    pub fn explain(&mut self, anchor: Point<Pixels>, text: SharedString, cx: &mut Context<Self>) {
        self.explained = Some((anchor, text));
        cx.notify();
    }

    /// Enter, or a double-click: type a new value into the selection's
    /// head.
    pub(super) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Rows(rows) = &self.state else {
            return;
        };
        let Some(at) = rows.selection.map(|s| s.head()) else {
            return;
        };
        let editable = self
            .column_name(at.column)
            .is_some_and(|name| self.editable.columns.iter().any(|c| **c == *name));
        let Some(row) = self.key_of_row(at.row).filter(|_| editable) else {
            self.refuse(at, Unchangeable::Column, cx);
            return;
        };
        let key: Vec<&str> = row.iter().map(|k| &**k).collect();
        if self.edits.deleted(&key) {
            self.refuse(at, Unchangeable::Deleted, cx);
            return;
        }
        let Some((value, cut)) = self.cell(at.row, at.column) else {
            return;
        };
        if cut {
            self.refuse(at, Unchangeable::Cut, cx);
            return;
        }
        let Some(name) = self.column_name(at.column) else {
            return;
        };
        let shown = self.edits.value(&key, name).unwrap_or(value);
        // The edit's own copies: the page they are from may be let go.
        let (column, held): (Box<str>, Option<Box<str>>) = (name.into(), value.map(Into::into));
        let field = cx.new(|cx| {
            TextField::new(shown.unwrap_or_default(), cx)
                .mono()
                .with_placeholder("NULL")
        });
        let submitted = cx.subscribe_in(&field, window, |grid, _, event, window, cx| {
            if *event == FieldEvent::Submit {
                grid.finish_edit(true, window, cx);
            }
        });
        // Clicking away keeps what was typed, as a spreadsheet does.
        let focus = field.read(cx).focus_handle(cx);
        let left = cx.on_blur(&focus, window, |grid, window, cx| {
            grid.finish_edit(true, window, cx);
        });
        focus.focus(window, cx);
        self.explained = None;
        self.editing = Some(CellEdit {
            at,
            key: row,
            column,
            held,
            field,
            _events: [submitted, left],
        });
        cx.notify();
    }

    /// Ends typing into a cell: what was typed becomes the cell's pending
    /// value when `keep`, else is dropped. Typed back to what the row
    /// held, the cell has no edit.
    pub(super) fn finish_edit(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        if keep {
            let text = editing.field.read(cx).text();
            let (name, held) = (&*editing.column, editing.held.as_deref());
            let key: Vec<&str> = editing.key.iter().map(|k| &**k).collect();
            let pending = self.edits.value(&key, name).unwrap_or(held);
            // An empty field over NULL leaves it NULL; NULL is set with ⌫.
            let after = if text.is_empty() && pending.is_none() {
                None
            } else {
                Some(text)
            };
            self.edits.set(&key, name, held, after);
            cx.emit(ResultEvent::Edited);
        }
        cx.notify();
    }

    /// The cells of the selection, row by row, that are held.
    fn selected_cells(&self) -> Vec<At> {
        let State::Rows(rows) = &self.state else {
            return Vec::new();
        };
        let Some(selection) = rows.selection else {
            return Vec::new();
        };
        let columns = selection.columns(rows.columns.len());
        selection
            .rows()
            .filter(|row| rows.pages.row(*row).is_some())
            .flat_map(|row| columns.clone().map(move |column| At { row, column }))
            .collect()
    }

    /// ⌫: the selected cells become NULL, where the column may be.
    pub(super) fn set_null(&mut self, cx: &mut Context<Self>) {
        let cells = self.selected_cells();
        let one = cells.len() == 1;
        for at in cells {
            let Some(name) = self.column_name(at.column) else {
                continue;
            };
            let refused = if !self.editable.columns.iter().any(|c| **c == *name) {
                Some(Unchangeable::Column)
            } else if !self.editable.nullable.iter().any(|c| **c == *name) {
                Some(Unchangeable::NotNull)
            } else {
                None
            };
            let (Some(key), None) = (self.key_of_row(at.row), refused) else {
                if one {
                    self.refuse(at, refused.unwrap_or(Unchangeable::Column), cx);
                }
                continue;
            };
            let Some((held, cut)) = self.cell(at.row, at.column) else {
                continue;
            };
            if cut {
                if one {
                    self.refuse(at, Unchangeable::Cut, cx);
                }
                continue;
            }
            // Copies, for the same reason as typing.
            let (name, held): (Box<str>, Option<Box<str>>) = (name.into(), held.map(Into::into));
            let key: Vec<&str> = key.iter().map(|k| &**k).collect();
            self.edits.set(&key, &name, held.as_deref(), None);
        }
        cx.emit(ResultEvent::Edited);
        cx.notify();
    }

    /// ⌘⌫: the selected rows are to be deleted, or, marked already, kept.
    pub(super) fn toggle_delete(&mut self, cx: &mut Context<Self>) {
        let State::Rows(rows) = &self.state else {
            return;
        };
        let Some(selection) = rows.selection else {
            return;
        };
        if !self.editable.delete || self.table().is_none() {
            self.refuse(selection.head(), Unchangeable::Delete, cx);
            return;
        }
        let keys: Vec<Box<[Box<str>]>> = selection
            .rows()
            .filter_map(|row| self.key_of_row(row))
            .collect();
        for key in keys {
            let key: Vec<&str> = key.iter().map(|k| &**k).collect();
            self.edits.toggle_delete(&key);
        }
        cx.emit(ResultEvent::Edited);
        cx.notify();
    }

    /// A new row to add with these values: pending, like any edit, and
    /// shown in the table once committed.
    pub fn add_row(&mut self, values: Vec<(Box<str>, Option<Box<str>>)>, cx: &mut Context<Self>) {
        self.edits.insert(values);
        cx.emit(ResultEvent::Edited);
        cx.notify();
    }

    /// The field over the cell being typed into, and a refusal's words
    /// under the selected cell.
    pub(super) fn edit_overlays(&self, palette: &Palette) -> Vec<AnyElement> {
        let State::Rows(rows) = &self.state else {
            return Vec::new();
        };
        let Some(layout) = rows.layout.as_ref() else {
            return Vec::new();
        };
        let field = self.editing.as_ref().map(|editing| {
            let bounds = layout.cell_bounds(editing.at, rows.scroll);
            deferred(
                anchored().position(bounds.origin).child(
                    div()
                        .w(bounds.size.width.max(px(180.)))
                        .h(bounds.size.height)
                        .flex()
                        .items_center()
                        // Entity handles are cheap references.
                        .child(editing.field.clone()),
                ),
            )
            .into_any_element()
        });
        let note = self.explained.as_ref().map(|(anchor, text)| {
            deferred(
                anchored()
                    .position(point(anchor.x, anchor.y + px(2.)))
                    .snap_to_window()
                    .child(
                        div()
                            .max_w(px(360.))
                            .px(px(S3))
                            .py(px(S2))
                            .rounded(px(RADIUS))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .bg(rgb(palette.work))
                            .shadow(popover_shadow(palette))
                            .caption()
                            .text_color(rgb(palette.work_text))
                            .child(text.clone()),
                    ),
            )
            .into_any_element()
        });
        field.into_iter().chain(note).collect()
    }
}
