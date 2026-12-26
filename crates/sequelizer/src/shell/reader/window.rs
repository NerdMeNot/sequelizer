//! The reader in its window: which cell it shows, and where it is drawn.

use gpui::{AnyElement, AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use gpui::{IntoElement, ParentElement, Styled, div, px};

use super::{Cell, ReaderEvent, ReaderView};
use crate::shell::table::TableView;
use crate::shell::whole::{CellAt, How};
use crate::shell::{ObjectTab, Panel, QueryTab, Shell, Shown};

/// The window's reader, and the shell's ear on it.
pub(in crate::shell) struct ReaderHold {
    pub view: Entity<ReaderView>,
    _events: Subscription,
}

impl ReaderHold {
    pub(in crate::shell) fn new(window: &Window, cx: &mut Context<Shell>) -> Self {
        let view = cx.new(ReaderView::new);
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| {
            shell.reader_asked(event, window, cx);
        });
        Self {
            view,
            _events: events,
        }
    }
}

impl QueryTab {
    /// Whether its rows are what is drawn.
    fn shows_rows(&self, cx: &gpui::App) -> bool {
        match self.object.as_ref().map(|object| &object.view) {
            None => matches!(self.panel, Panel::Result(_)),
            Some(Shown::Table(view)) => view.read(cx).shows_rows(),
            Some(Shown::Other(view)) => view.read(cx).shows_rows(),
            Some(_) => false,
        }
    }
}

impl Shell {
    /// ⌥Space: the picked cell's value beside the rows, or away again.
    pub(in crate::shell) fn toggle_reader(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reader.view.read(cx).is_open() {
            self.reader.view.update(cx, ReaderView::close);
        } else {
            self.open_reader(window, cx);
        }
    }

    pub(in crate::shell) fn open_reader(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.reader.view.update(cx, ReaderView::open);
        self.read_picked(cx);
        // ↑ and ↓ go on being the rows'.
        self.focus_rows(window, cx);
        cx.notify();
    }

    /// ⌘F on the rows: finds in the picked cell's value.
    pub(in crate::shell) fn find_in_value(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reader.view.read(cx).is_open() {
            self.open_reader(window, cx);
        }
        self.reader
            .view
            .update(cx, |reader, cx| reader.focus_find(window, cx));
    }

    fn focus_rows(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.shown().read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// The cell picked in the rows in front.
    fn picked_cell(&self, cx: &gpui::App) -> Option<CellAt> {
        let tab = self.active_tab().filter(|tab| tab.shows_rows(cx))?;
        let index = match (&tab.object, &tab.panel) {
            (None, Panel::Result(index)) => *index,
            _ => 0,
        };
        let (row, column) = tab.grid(index)?.read(cx).picked()?;
        Some(CellAt {
            number: tab.number,
            index,
            row,
            column,
        })
    }

    /// Shows the picked cell in the reader, where that is open.
    pub(in crate::shell) fn read_picked(&self, cx: &mut Context<Self>) {
        if !self.reader.view.read(cx).is_open() {
            return;
        }
        let Some(at) = self.picked_cell(cx) else {
            self.reader.view.update(cx, ReaderView::show_nothing);
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.number == at.number) else {
            return;
        };
        let Some(grid) = tab.grid(at.index).map(|grid| grid.read(cx)) else {
            return;
        };
        let column = grid.columns().and_then(|columns| columns.get(at.column));
        let (Some(column), Some((value, cut))) = (column, grid.cell(at.row, at.column)) else {
            // Its page is on the way.
            self.reader.view.update(cx, ReaderView::show_nothing);
            return;
        };
        let cell = Cell {
            at,
            dialect: self.source.dialect,
            // The reader's own copies: the grid may page past the cell.
            column: column.name.clone(),
            type_name: column.type_name.clone(),
            filterable: tab.object.as_ref().and_then(ObjectTab::table).is_some(),
            held: value.map(Into::into),
        };
        let rest = cut.then(|| self.whole_cell(at, How::ByKey, cx)).flatten();
        self.reader.view.update(cx, |reader, cx| {
            reader.show(cell, rest, cx);
        });
    }

    /// The rows changed, or others are in front: the reader goes along,
    /// unless it shows that cell already.
    pub(in crate::shell) fn reader_follows(&self, cx: &mut Context<Self>) {
        let reader = self.reader.view.read(cx);
        if !reader.is_open() {
            return;
        }
        let same = self.picked_cell(cx).is_some_and(|at| {
            let tab = self.tabs.iter().find(|tab| tab.number == at.number);
            let grid = tab.and_then(|tab| tab.grid(at.index));
            grid.and_then(|grid| grid.read(cx).cell(at.row, at.column))
                .is_some_and(|(held, _)| reader.is_of(at, held))
        });
        if !same {
            self.read_picked(cx);
        }
    }

    fn reader_asked(&self, event: &ReaderEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.reader.view.read(cx).at();
        match event {
            ReaderEvent::Closed => {
                self.focus_rows(window, cx);
                cx.notify();
            }
            ReaderEvent::ReadOn => {
                if let Some(whole) = at.and_then(|at| self.whole_cell(at, How::Again, cx)) {
                    self.reader
                        .view
                        .update(cx, |reader, cx| reader.read_again(whole, cx));
                }
            }
            ReaderEvent::Row(down) => {
                let grid = self.active_tab().map(|tab| tab.shown().clone());
                if let Some(grid) = grid {
                    grid.update(cx, |grid, cx| grid.step(*down, 0, false, cx));
                }
            }
            ReaderEvent::Filter(filter) => {
                if let Some(view) = self.table_in_front() {
                    // The bar's own copy.
                    let filter = (**filter).clone();
                    view.update(cx, |view, cx| view.add_filters(vec![filter], cx));
                }
            }
        }
    }

    fn table_in_front(&self) -> Option<Entity<TableView>> {
        let object = self.active_tab()?.object.as_ref()?;
        // An entity handle is a cheap reference.
        object.table().cloned()
    }

    /// Parts the reader's lines for the room it is about to be drawn in.
    pub(in crate::shell) fn fit_reader(&self, panel: f32, cx: &mut Context<Self>) {
        if self.reader.view.read(cx).is_open() {
            self.reader.view.update(cx, |reader, _| reader.fit(panel));
        }
    }

    /// `rows` with the reader beside them, where it is open.
    pub(in crate::shell) fn with_reader(
        &self,
        tab: &QueryTab,
        rows: AnyElement,
        panel: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let reader = self.reader.view.read(cx);
        if !reader.is_open() || !tab.shows_rows(cx) {
            return rows;
        }
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(rows))
            .child(
                div()
                    .w(px(reader.width_in(panel)))
                    .flex_none()
                    .h_full()
                    // An entity handle is a cheap reference.
                    .child(self.reader.view.clone()),
            )
            .into_any_element()
    }
}
