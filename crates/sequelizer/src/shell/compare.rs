//! The same table on two environments, side by side (the Moving boards'
//! M4): each side's row estimate, the columns that differ, and the newest
//! rows by key from each, matched by key with each difference marked
//! (`sequelizer_engine::compare`).
//!
//! Each side is read once, through its own place: its window's connection
//! when that window is open, otherwise a short session of its own as the
//! connection's login, closed as soon as it is read. Two reads a side (the
//! table's details, then its newest rows); nothing is written.

use std::sync::Arc;
use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Task, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::compare::{self, Columns, Differs, Line};
use sequelizer_pg::Cell;
use sequelizer_store::SavedConnection;

use super::table::card;
use crate::db::{Connection, Credentials};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, dot, menu_panel, menu_row};
use crate::{units, windows};

/// How many of the newest rows each side reads.
const NEWEST: u32 = 8;

/// The width of each shown column in the rows' grids.
const CELL: f32 = 120.;

/// What one side read.
struct Read {
    /// The catalog's estimate; `None` when never analyzed.
    estimate: Option<u64>,
    columns: Vec<compare::Column>,
    /// The newest rows, newest first; none when there is no key to read
    /// them by.
    rows: Vec<compare::Row>,
    /// The key's columns, "id", when the table has one this login reads.
    key: Option<String>,
    at: SystemTime,
}

enum State {
    Reading { _task: Task<()> },
    Read(Box<Read>),
    Failed(SharedString),
}

struct Side {
    saved: SavedConnection,
    state: State,
}

impl Side {
    fn read(&self) -> Option<&Read> {
        match &self.state {
            State::Read(read) => Some(read),
            State::Reading { .. } | State::Failed(_) => None,
        }
    }
}

/// The two sides compared, once both are read.
struct Compared {
    columns: Columns,
    lines: Vec<Line>,
}

pub(super) struct CompareView {
    appearance: Appearance,
    focus: FocusHandle,
    schema: Box<str>,
    name: Box<str>,
    sides: [Side; 2],
    /// This database's environments, to compare with another.
    others: Vec<SavedConnection>,
    choosing: bool,
    compared: Option<Compared>,
    /// This Mac's offset from UTC, for when each side was read.
    offset: Option<i64>,
}

impl Focusable for CompareView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CompareView {
    /// Compares `table` on `left` and `right`, reading both at once.
    pub(super) fn new(
        table: (Box<str>, Box<str>),
        (left, right): (SavedConnection, SavedConnection),
        others: Vec<SavedConnection>,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let asking = cx.global::<Local>().ask(|store| store.local_offset().ok());
        cx.spawn(async move |view, cx| {
            if let Some(Some(offset)) = asking.await {
                view.update(cx, |view, cx| {
                    view.offset = Some(offset);
                    cx.notify();
                })
                // The tab closed meanwhile.
                .ok();
            }
        })
        .detach();
        let side = |saved| Side {
            saved,
            state: State::Failed(SharedString::default()),
        };
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            schema: table.0,
            name: table.1,
            sides: [side(left), side(right)],
            others,
            choosing: false,
            compared: None,
            offset: None,
        };
        view.read_side(0, cx);
        view.read_side(1, cx);
        view
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// "public.orders".
    pub(super) fn table(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    /// "staging ⇄ production".
    pub(super) fn between(&self) -> String {
        let [left, right] = &self.sides;
        format!(
            "{} ⇄ {}",
            left.saved.environment.name, right.saved.environment.name
        )
    }

    /// Reads both sides again.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.read_side(0, cx);
        self.read_side(1, cx);
    }

    /// Reads side `at` through its window's connection, or a short
    /// session of its own when its window isn't open.
    fn read_side(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(side) = self.sides.get(at) else {
            return;
        };
        let saved = &side.saved;
        // The read's own copies: it outlives this borrow.
        let (schema, name) = (self.schema.clone(), self.name.clone());
        let held = windows::connection_of(saved.id, cx);
        let opening = held.is_none().then(|| {
            (
                windows::prepared(windows::target_of(saved), cx),
                Credentials::of(saved),
            )
        });
        let task = cx.spawn(async move |view, cx| {
            let connection = match (held, opening) {
                (Some(held), _) => Ok(held),
                (None, Some((target, credentials))) => {
                    let target = target.await;
                    cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials))
                        .await
                        .map_err(|error| error.to_string())
                }
                (None, None) => Err("There was nothing to read it through.".to_owned()),
            };
            let read = match connection {
                Ok(connection) => read(&connection, &schema, &name).await,
                Err(error) => Err(error),
            };
            // A session opened for this read closes here, with its handle.
            view.update(cx, |view, cx| view.arrived(at, read, cx))
                // The tab closed meanwhile.
                .ok();
        });
        if let Some(side) = self.sides.get_mut(at) {
            side.state = State::Reading { _task: task };
        }
        self.compared = None;
        cx.notify();
    }

    fn arrived(&mut self, at: usize, read: Result<Read, String>, cx: &mut Context<Self>) {
        if let Some(side) = self.sides.get_mut(at) {
            side.state = match read {
                Ok(read) => State::Read(Box::new(read)),
                Err(error) => State::Failed(error.into()),
            };
        }
        self.compare();
        cx.notify();
    }

    /// Sets the two reads side by side, once both are in.
    fn compare(&mut self) {
        let [left, right] = &self.sides;
        self.compared = left.read().zip(right.read()).map(|(left, right)| {
            let columns = compare::columns(&left.columns, &right.columns);
            let count = usize::try_from(NEWEST).unwrap_or(usize::MAX);
            let lines = compare::rows(&columns, &left.rows, &right.rows, count);
            Compared { columns, lines }
        });
    }

    /// What the comparison waits for: "Reading…", or which side couldn't
    /// be read.
    fn waiting(&self) -> String {
        self.sides
            .iter()
            .find(|side| matches!(side.state, State::Failed(_)))
            .map_or_else(
                || "Reading…".to_owned(),
                |side| {
                    format!(
                        "Not compared: {} couldn't be read.",
                        side.saved.environment.name
                    )
                },
            )
    }

    /// Swap: the right side on the left.
    fn swap(&mut self, cx: &mut Context<Self>) {
        self.sides.swap(0, 1);
        self.compare();
        cx.notify();
    }

    /// Compare with another environment in place of the right side.
    fn compare_with(&mut self, id: i64, cx: &mut Context<Self>) {
        self.choosing = false;
        let Some(other) = self.others.iter().find(|o| o.id == id) else {
            return;
        };
        // The side's own copy of the connection's settings.
        self.sides[1] = Side {
            saved: other.clone(),
            state: State::Failed(SharedString::default()),
        };
        self.read_side(1, cx);
    }

    /// Open each: the table in each side's window.
    fn open_each(&self, cx: &mut Context<Self>) {
        for side in &self.sides {
            // Each window keeps its own copies.
            let saved = side.saved.clone();
            let table = (self.schema.clone(), self.name.clone());
            cx.defer(move |cx| windows::open_saved_table(saved, table, cx));
        }
    }

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let pill = |side: &Side| {
            let hue = palette.hue(side.saved.environment.hue);
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .px(px(S2))
                .py(px(2.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .small()
                .semibold()
                .child(dot(hue, 7.))
                .child(side.saved.environment.name.to_string())
        };
        let [left, right] = &self.sides;
        let choices = self
            .others
            .iter()
            .filter(|o| self.sides.iter().all(|s| s.saved.id != o.id))
            .count();
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().mono_headline().child(self.table()))
            .child(pill(left))
            .child(div().text_color(rgb(palette.muted)).child("⇄"))
            .child(pill(right))
            .child(div().flex_1())
            .child(
                Button::new("compare-swap", "Swap")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.swap(cx))),
            )
            .child(
                div()
                    .relative()
                    .child(
                        Button::new("compare-with", "Compare with… ▾")
                            .small()
                            .render(palette)
                            .when(choices > 0, |b| {
                                b.on_click(cx.listener(|view, _, _, cx| {
                                    view.choosing = !view.choosing;
                                    cx.notify();
                                }))
                            }),
                    )
                    .when(self.choosing, |d| d.child(self.choices(palette, cx))),
            )
            .child(
                Button::new("compare-open-each", "Open each")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.open_each(cx))),
            )
    }

    /// Compare with…'s menu: this database's other environments.
    fn choices(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = self
            .others
            .iter()
            .filter(|o| self.sides.iter().all(|s| s.saved.id != o.id))
            .map(|other| {
                let id = other.id;
                menu_row(
                    ("compare-choice", u64::try_from(id).unwrap_or_default()),
                    other.environment.name.to_string(),
                    None,
                    true,
                    palette,
                )
                .on_click(cx.listener(move |view, _, _, cx| view.compare_with(id, cx)))
            });
        div().absolute().top_full().right_0().child(deferred(
            anchored().child(
                menu_panel(palette)
                    .id("compare-choices")
                    .occlude()
                    .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                        view.choosing = false;
                        cx.notify();
                    }))
                    .children(rows),
            ),
        ))
    }

    /// Each side's row estimate, the columns that differ, and how the
    /// newest rows compare.
    fn summary(&self, palette: &Palette) -> Div {
        let box_ = |title: String| {
            card(palette)
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .px(px(S4))
                .py(px(S3))
                .child(div().caption().text_color(rgb(palette.muted)).child(title))
        };
        let estimates = self.sides.iter().map(|side| {
            let figure = match &side.state {
                State::Read(read) => read
                    .estimate
                    .map_or_else(|| "not counted yet".to_owned(), units::grouped),
                State::Reading { .. } => "reading…".to_owned(),
                State::Failed(_) => "—".to_owned(),
            };
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .child(div().headline().tabular().child(figure))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(side.saved.environment.name.to_string()),
                )
        });
        let [left, right] = &self.sides;
        let columns = self.columns_box(palette, box_);
        let key = left
            .read()
            .and_then(|r| r.key.as_deref())
            .or_else(|| right.read().and_then(|r| r.key.as_deref()));
        let newest = box_(key.map_or_else(
            || "The newest rows".to_owned(),
            |key| format!("The {NEWEST} newest by {key}"),
        ))
        .child(match (&self.compared, key) {
            (Some(compared), Some(_)) => {
                let (one, differ, same) = compare::tally(&compared.lines);
                div().body().tabular().child(format!(
                    "{one} on one side only · {differ} differ · {same} match"
                ))
            }
            (Some(_), None) => div()
                .small()
                .child("No key this login can read: rows can't be matched."),
            (None, _) => div()
                .small()
                .text_color(rgb(palette.muted))
                .child(self.waiting()),
        })
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child("Read once from each place's own session. Nothing is written."),
        );
        div()
            .flex()
            .gap(px(S3))
            .child(box_("Rows (estimate)".to_owned()).children(estimates))
            .child(columns)
            .child(newest)
    }

    /// The columns that differ, in the summary's card.
    fn columns_box(&self, palette: &Palette, box_: impl Fn(String) -> Div) -> Div {
        let [left, right] = &self.sides;
        let (left_name, right_name) = (&left.saved.environment.name, &right.saved.environment.name);
        match &self.compared {
            Some(compared) => {
                let differ = compared.columns.differ.len();
                let lines = compared.columns.differ.iter().map(|(name, how)| {
                    let (type_name, said) = match how {
                        Differs::OnlyLeft(t) => (t.to_string(), format!("On {left_name} only.")),
                        Differs::OnlyRight(t) => (t.to_string(), format!("On {right_name} only.")),
                        Differs::Type { left, right } => (
                            String::new(),
                            format!("{left} on {left_name}, {right} on {right_name}."),
                        ),
                    };
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .gap(px(S2))
                                .child(div().mono().semibold().child(name.to_string()))
                                .child(
                                    div().mono().text_color(rgb(palette.muted)).child(type_name),
                                ),
                        )
                        .child(div().small().child(said))
                });
                let rest = match (differ, compared.columns.matching) {
                    (0, n) => format!("All {n} columns match."),
                    (_, 0) => "No other column matches.".to_owned(),
                    (_, 1) => "The other column matches.".to_owned(),
                    (_, n) => format!("The other {n} columns match."),
                };
                box_(match differ {
                    0 => "Columns".to_owned(),
                    n => format!("Columns · {n} differ{}", if n == 1 { "s" } else { "" }),
                })
                .children(lines)
                .child(div().small().text_color(rgb(palette.muted)).child(rest))
            }
            None => box_("Columns".to_owned()).child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(self.waiting()),
            ),
        }
    }

    /// One side's newest rows, lined up with the other's.
    fn side_rows(&self, at: usize, palette: &Palette) -> Div {
        let Some(side) = self.sides.get(at) else {
            return div();
        };
        let hue = palette.hue(side.saved.environment.hue);
        let env = &side.saved.environment.name;
        let when = side
            .read()
            .and_then(|read| super::moving::clock(read.at, self.offset?))
            .map_or_else(String::new, |at| format!(" · read {at}"));
        let head = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S3))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(dot(hue, 8.))
            .child(div().body().semibold().child(env.to_string()))
            .child(
                div()
                    .small()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(format!("{}{when}", side.saved.host)),
            );
        let body = match (&side.state, &self.compared) {
            (State::Failed(error), _) => div()
                .p(px(S3))
                .small()
                .text_color(rgb(palette.danger))
                .child(error.clone()),
            (State::Reading { .. }, _) => div()
                .p(px(S3))
                .small()
                .text_color(rgb(palette.muted))
                .child("Reading…"),
            (State::Read(_), None) => div()
                .p(px(S3))
                .small()
                .text_color(rgb(palette.muted))
                .child(self.waiting()),
            (State::Read(read), Some(compared)) => Self::grid((at, env), read, compared, palette),
        };
        card(palette)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .child(body)
    }

    /// Side `at`'s rows (its environment `env`) under the shown columns.
    fn grid((at, env): (usize, &str), read: &Read, compared: &Compared, palette: &Palette) -> Div {
        let column_at = |shown: &compare::Shown| if at == 0 { shown.left } else { shown.right };
        let cell = |text: SharedString| {
            div()
                .w(px(CELL))
                .flex_none()
                .px(px(S2))
                .h(px(26.))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(text)
        };
        let heads = compared.columns.shown.iter().map(|shown| {
            cell(shown.name.to_string().into())
                .caption()
                .semibold()
                .when(column_at(shown).is_none(), |d| {
                    d.text_color(rgb(palette.muted)).line_through()
                })
        });
        let lines = compared.lines.iter().map(|line| {
            let row = if at == 0 { line.left } else { line.right };
            let row = row.and_then(|r| read.rows.get(r));
            let one = line.one_side();
            let cells: Vec<AnyElement> = match row {
                None => vec![
                    cell(format!("not on {env}").into())
                        .flex_1()
                        .small()
                        .text_color(rgb(palette.muted))
                        .into_any_element(),
                ],
                Some(row) => compared
                    .columns
                    .shown
                    .iter()
                    .zip(line.differs.iter())
                    .map(|(shown, differs)| match column_at(shown) {
                        None => cell("—".into())
                            .bg(rgb(palette.stripe))
                            .text_color(rgb(palette.muted))
                            .into_any_element(),
                        Some(c) => {
                            let text = match row.cells.get(c) {
                                Some(Some(text)) => SharedString::from(text.to_string()),
                                Some(None) | None => "NULL".into(),
                            };
                            cell(text)
                                .mono()
                                .small()
                                .when(*differs, |d| {
                                    d.bg(rgb(palette.pending)).text_color(rgb(palette.warning))
                                })
                                .into_any_element()
                        }
                    })
                    .collect(),
            };
            div()
                .flex()
                .border_b_1()
                .border_color(rgb(palette.line))
                .when(one, |d| d.bg(rgb(palette.chip)))
                .children(cells)
        });
        div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .children(heads),
            )
            .children(lines)
    }

    fn legend(palette: &Palette) -> Div {
        let swatch = |color: u32, label: String| {
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .child(div().size(px(10.)).rounded(px(2.)).bg(rgb(color)))
                .child(label)
        };
        div()
            .flex()
            .gap(px(S4))
            .small()
            .text_color(rgb(palette.muted))
            .child(swatch(palette.pending, "differs".to_owned()))
            .child(swatch(palette.stripe, "column one side lacks".to_owned()))
            .child(swatch(palette.chip, "row on one side only".to_owned()))
    }
}

/// One side's read: the table's details, then its newest rows by key.
async fn read(connection: &Connection, schema: &str, name: &str) -> Result<Read, String> {
    let table = connection
        .table(schema, name)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("There is no {schema}.{name} here, or this login can't see it."))?;
    let details = table.details();
    let estimate = details.about.rows;
    let readable = || {
        details
            .columns
            .iter()
            .filter(|c| c.readable)
            .map(|c| compare::Column {
                // The comparison's own copies.
                name: c.name.clone(),
                type_name: c.type_name.clone(),
            })
            .collect()
    };
    let Some(source) = table.source() else {
        return Ok(Read {
            estimate,
            columns: readable(),
            rows: Vec::new(),
            key: None,
            at: SystemTime::now(),
        });
    };
    let key: Vec<&str> = source.key.columns.iter().map(|c| &*c.name).collect();
    let key = key.join(", ");
    let source = Arc::new(source);
    let newest = connection
        .newest_table_rows(&source, NEWEST)
        .await
        .map_err(|error| error.to_string())?;
    // The cells come in the read's column order: the columns are named
    // in it, with the catalog's spelling of each type.
    let columns = newest
        .columns
        .iter()
        .map(|c| compare::Column {
            // The comparison's own copies.
            name: c.name.clone(),
            type_name: details
                .columns
                .iter()
                .find(|d| d.name == c.name)
                .map_or_else(|| c.type_name.clone(), |d| d.type_name.clone()),
        })
        .collect();
    let page = &newest.first;
    let rows = (0..page.rows())
        .filter_map(|row| {
            let key = sequelizer_pg::keyset::key_of(page, row, &newest.key_at)?;
            let cells = (0..newest.columns.len())
                .map(|column| match page.cell(row, column) {
                    Some(Cell::Text { text, .. }) => Some(Box::from(text)),
                    Some(Cell::Null) | None => None,
                })
                .collect();
            Some(compare::Row { key, cells })
        })
        .collect();
    Ok(Read {
        estimate,
        columns,
        rows,
        key: Some(key),
        at: SystemTime::now(),
    })
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .id("compare")
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(S4))
            .px(px(S4 + S2))
            .py(px(S4))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .child(self.header(palette, cx))
            .child(self.summary(palette))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .child(self.side_rows(0, palette))
                    .child(self.side_rows(1, palette)),
            )
            .child(Self::legend(palette))
    }
}

impl super::Shell {
    /// Compare with…: the active table tab's table, here and on the next
    /// environment (the one before, for the last).
    pub(super) fn compare_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .active_tab()
            .and_then(|tab| tab.object.as_ref())
            .and_then(super::ObjectTab::table)
        else {
            return;
        };
        let (schema, name) = view.read(cx).names();
        // The comparison's own copies of the names.
        let table = (Box::from(schema), Box::from(name));
        self.open_compare(table, window, cx);
    }

    /// `SEQUELIZER_DEV_COMPARE`'s table, once the window can open tabs.
    pub(super) fn open_pending_compare(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(table) = self.pending_compare.take() {
            cx.defer_in(window, move |shell, window, cx| {
                shell.open_compare(table, window, cx);
            });
        }
    }

    /// A Compare tab for `table`: this environment on the left, the next
    /// one in the pipeline on the right.
    fn open_compare(
        &mut self,
        table: (Box<str>, Box<str>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(here) = &self.saved else {
            return;
        };
        let siblings = &self.switcher.siblings;
        let at = siblings.iter().position(|s| s.id == here.id);
        let later = at.and_then(|at| siblings.iter().skip(at + 1).find(|s| !s.replica));
        let earlier = at.and_then(|at| siblings.iter().take(at).rev().find(|s| !s.replica));
        let Some(other) = later.or(earlier) else {
            return;
        };
        // The view's own copies of both connections' settings and of the
        // database's environments.
        let sides = (here.clone(), other.clone());
        let others = siblings.clone();
        let appearance = self.appearance;
        let view = cx.new(|cx| CompareView::new(table, sides, others, appearance, cx));
        // The table's name, and beside it the two environments.
        let title = view.read(cx).name.to_string();
        // The tab's handle and the subscription's.
        let view_for_tab = Entity::clone(&view);
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(super::ObjectTab {
            view: super::Shown::Compare(view),
            // Swap and Compare with… change the tab's subtitle.
            _events: cx.observe(&view_for_tab, |_, _, cx| cx.notify()),
        });
        tab.title = Some(title.into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        cx.notify();
    }
}
