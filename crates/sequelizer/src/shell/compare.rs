//! The same table or query on two environments, side by side (the Moving
//! boards' M4), set side by side by `sequelizer_engine::compare`.
//!
//! A table: each side's row estimate, the columns that differ, and the
//! newest rows by key from each, matched by key with each difference
//! marked. Each side is read once through its own place: its window's
//! connection when that window is open, otherwise a short session of its
//! own as the connection's login, closed as soon as it is read.
//!
//! A query: its first rows on each side, in the order each returned them.
//! It always runs in a short session of its own, read-only, with timeouts,
//! rolled back after (the window's session holds the person's transaction
//! and the grid's open result, which it must not touch); on a protected
//! environment other than this window's, only once the database's name is
//! typed, as for carried SQL. Nothing is written either way.

use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::compare::{self, Columns, Differs, KeyOrder, Line, Tally};
use sequelizer_engine::result::Cell;
use sequelizer_store::SavedConnection;

use super::Pending;
use super::flat::card;
use crate::db::{Connection, Credentials};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{HAIR, RADIUS, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, dot, menu_panel, menu_row};
use crate::units;
use crate::windows::{self, Then};

/// How many of a table's newest rows each side reads.
const NEWEST: u32 = 8;

/// How many of a query's first rows each side reads.
const FIRST: u32 = 50;

/// The width of each shown column in the rows' grids.
const CELL: f32 = 120.;

/// What is compared.
#[derive(Debug, Clone)]
pub(super) enum What {
    Table {
        schema: Box<str>,
        name: Box<str>,
    },
    /// A query's text, run read-only on both.
    Query(Box<str>),
}

/// What one side read.
struct Read {
    /// The catalog's estimate; `None` when never analyzed, or for a query.
    estimate: Option<u64>,
    columns: Vec<compare::Column>,
    /// A table's newest rows, newest first (none when there is no key to
    /// read them by), or a query's first rows.
    rows: Vec<compare::Row>,
    /// The key's columns, "id", when the table has one this login reads.
    key: Option<String>,
    /// How each of the key's columns orders.
    order: Vec<KeyOrder>,
    at: SystemTime,
}

enum State {
    Reading {
        _task: Task<()>,
    },
    Read(Box<Read>),
    Failed(SharedString),
    /// A query on a protected environment, waiting for its database's
    /// name.
    Held {
        field: Entity<TextField>,
        wrong: bool,
        _events: Subscription,
    },
}

struct Side {
    saved: SavedConnection,
    state: State,
    /// The database's name was typed: a query may run here.
    named: bool,
}

impl Side {
    const fn new(saved: SavedConnection) -> Self {
        Self {
            saved,
            state: State::Failed(SharedString::new_static("")),
            named: false,
        }
    }

    fn read(&self) -> Option<&Read> {
        match &self.state {
            State::Read(read) => Some(read),
            State::Reading { .. } | State::Failed(_) | State::Held { .. } => None,
        }
    }
}

/// The two sides compared, once both are read.
struct Compared {
    columns: Columns,
    lines: Vec<Line>,
}

pub(super) struct CompareView {
    focus: FocusHandle,
    what: What,
    sides: [Side; 2],
    /// This window's saved connection: a query runs here without asking.
    here: i64,
    /// This database's environments, to compare with another.
    others: Rc<[SavedConnection]>,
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
    /// Compares `what` on `left` (this window's) and `right`, reading
    /// both at once.
    pub(super) fn new(
        what: What,
        (left, right): (SavedConnection, SavedConnection),
        others: Rc<[SavedConnection]>,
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
        let here = left.id;
        let mut view = Self {
            focus: cx.focus_handle(),
            what,
            sides: [Side::new(left), Side::new(right)],
            here,
            others,
            choosing: false,
            compared: None,
            offset: None,
        };
        view.reload(cx);
        view
    }

    /// What is compared, said once: "public.orders", or the query's first
    /// line.
    pub(super) fn title(&self) -> String {
        match &self.what {
            What::Table { schema, name } => {
                let [here, _] = &self.sides;
                here.saved.engine.dialect().called(schema, name)
            }
            What::Query(sql) => {
                let line = sql.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                let line = line.trim();
                match line.char_indices().nth(60) {
                    Some((cut, _)) => format!("{}…", line.get(..cut).unwrap_or(line)),
                    None => line.to_owned(),
                }
            }
        }
    }

    /// The tab's title: the table's name, or "Query".
    pub(super) fn tab_title(&self) -> String {
        match &self.what {
            What::Table { name, .. } => name.to_string(),
            What::Query(_) => "Query".to_owned(),
        }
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
        for at in 0..self.sides.len() {
            self.read_side(at, cx);
        }
    }

    /// Reads side `at`: a table through its window's connection, or a
    /// short session of its own when its window isn't open; a query always
    /// in a short session, once its name is typed where that is asked.
    fn read_side(&mut self, at: usize, cx: &mut Context<Self>) {
        let query = matches!(self.what, What::Query(_));
        let Some(side) = self.sides.get(at) else {
            return;
        };
        let saved = &side.saved;
        let id = saved.id;
        let state =
            if query && !side.named && saved.id != self.here && saved.environment.is_protected() {
                Self::guard(id, &saved.database, cx)
            } else {
                // A window that went to another database has nothing of this one.
                let held = windows::connection_of(saved.id, cx);
                let there = held
                    .as_ref()
                    .is_some_and(|held| *held.database() == *saved.database);
                // A query never reads through the window's session; it reads
                // with the same secrets in one of its own.
                let (held, like) = if query || !there {
                    (None, held.map(|c| Credentials::like(&c.spare())))
                } else {
                    (held, None)
                };
                let opening = held.is_none().then(|| {
                    (
                        windows::prepared(windows::target_of(saved), cx),
                        like.unwrap_or_else(|| Credentials::of(saved)),
                    )
                });
                // The read's own copy of what is compared: it outlives this
                // borrow.
                let what = self.what.clone();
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
                    let read = match (connection, &what) {
                        (Ok(connection), What::Table { schema, name }) => {
                            read_table(&connection, schema, name).await
                        }
                        (Ok(connection), What::Query(sql)) => read_query(&connection, sql).await,
                        (Err(error), _) => Err(error),
                    };
                    // A session opened for this read closes here, with its handle.
                    view.update(cx, |view, cx| view.arrived(id, read, cx))
                        // The tab closed meanwhile.
                        .ok();
                });
                State::Reading { _task: task }
            };
        if let Some(side) = self.sides.get_mut(at) {
            side.state = state;
        }
        self.compared = None;
        cx.notify();
    }

    /// A protected side's question before a query runs there: its
    /// database's name.
    fn guard(id: i64, database: &str, cx: &mut Context<Self>) -> State {
        // The field's own copy of the name, shown until something is typed.
        let database = database.to_owned();
        let field = cx.new(|cx| TextField::new("", cx).mono().with_placeholder(database));
        let events = cx.subscribe(&field, move |view, _, event, cx| match event {
            FieldEvent::Submit => view.run_named(id, cx),
            FieldEvent::Changed => cx.notify(),
        });
        Self::dev_named(id, &field, cx);
        State::Held {
            field,
            wrong: false,
            _events: events,
        }
    }

    /// `SEQUELIZER_DEV_CARRIED=<name>` also types that name into a
    /// comparison's guard and presses Run. For development, never in
    /// normal use.
    fn dev_named(id: i64, field: &Entity<TextField>, cx: &Context<Self>) {
        let Ok(name) = crate::switches::var("SEQUELIZER_DEV_CARRIED") else {
            return;
        };
        // The task's handle on the field.
        let field = Entity::clone(field);
        cx.spawn(async move |view, cx| {
            view.update(cx, |view, cx| {
                field.update(cx, |field, cx| field.set_text(&name, cx));
                view.run_named(id, cx);
            })
            // The tab closed meanwhile.
            .ok();
        })
        .detach();
    }

    /// Run there: the query runs on the side `id` once the name typed is
    /// its database's.
    fn run_named(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(at) = self.sides.iter().position(|s| s.saved.id == id) else {
            return;
        };
        let Some(side) = self.sides.get_mut(at) else {
            return;
        };
        let State::Held { field, wrong, .. } = &mut side.state else {
            return;
        };
        if field.read(cx).text().trim() == &*side.saved.database {
            side.named = true;
            self.read_side(at, cx);
        } else {
            *wrong = true;
            cx.notify();
        }
    }

    /// Side `id`'s read is in (if that side is still shown).
    fn arrived(&mut self, id: i64, read: Result<Read, String>, cx: &mut Context<Self>) {
        if let Some(side) = self.sides.iter_mut().find(|s| s.saved.id == id) {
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
        let query = matches!(self.what, What::Query(_));
        self.compared = left.read().zip(right.read()).map(|(left, right)| {
            let columns = compare::columns(&left.columns, &right.columns);
            let lines = if query {
                let count = usize::try_from(FIRST).unwrap_or(usize::MAX);
                compare::rows_in_order(&columns, &left.rows, &right.rows, count)
            } else {
                let count = usize::try_from(NEWEST).unwrap_or(usize::MAX);
                compare::rows(&columns, &left.rows, &right.rows, count, &left.order)
            };
            Compared { columns, lines }
        });
    }

    /// What the comparison waits for: which side couldn't be read, whose
    /// name is asked, or "Reading…".
    fn waiting(&self) -> String {
        let failed = self
            .sides
            .iter()
            .find(|side| matches!(side.state, State::Failed(_)));
        let held = self
            .sides
            .iter()
            .find(|side| matches!(side.state, State::Held { .. }));
        match (failed, held) {
            (Some(side), _) => format!(
                "Not compared: {} couldn't be read.",
                side.saved.environment.name
            ),
            (None, Some(side)) => format!(
                "Not run on {} until its name is typed.",
                side.saved.environment.name
            ),
            (None, None) => "Reading…".to_owned(),
        }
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
        self.sides[1] = Side::new(other.clone());
        self.read_side(1, cx);
    }

    /// Open each: the table in each side's window, or the query in the
    /// other side's window, unrun (as ⌃⌘↓ carries it).
    fn open_each(&self, cx: &mut Context<Self>) {
        let from = self
            .sides
            .iter()
            .find(|s| s.saved.id == self.here)
            .map(|s| Box::<str>::from(&*s.saved.environment.name));
        for side in &self.sides {
            // Each window keeps its own copies.
            let then = match &self.what {
                What::Table { schema, name } => {
                    Then::See(Pending::Table((schema.clone(), name.clone())))
                }
                // This window already has it.
                What::Query(_) if side.saved.id == self.here => continue,
                What::Query(sql) => Then::Write {
                    sql: sql.clone(),
                    from: from.clone(),
                },
            };
            let id = side.saved.id;
            cx.defer(move |cx| windows::open_saved(id, then, windows::Place::New, cx));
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
                .py(px(HAIR))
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
            .child(div().min_w_0().truncate().heading().child(self.title()))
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
                Button::new("compare-open-each", "Open each in a window")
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

    /// Each side's rows (estimated for a table, read for a query), the
    /// columns that differ, and how the rows compare.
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
        let query = matches!(self.what, What::Query(_));
        let counts = self.sides.iter().map(|side| {
            let figure = match &side.state {
                State::Read(read) if query => {
                    let n = u64::try_from(read.rows.len()).unwrap_or(u64::MAX);
                    let more = if n >= u64::from(FIRST) { "+" } else { "" };
                    format!("{}{more}", units::grouped(n))
                }
                State::Read(read) => read
                    .estimate
                    .map_or_else(|| "not counted yet".to_owned(), units::grouped),
                State::Reading { .. } => "reading…".to_owned(),
                State::Failed(_) | State::Held { .. } => "—".to_owned(),
            };
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .child(div().figure().child(figure))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(side.saved.environment.name.to_string()),
                )
        });
        let rows_title = if query {
            "Rows read"
        } else {
            "Rows (estimate)"
        };
        div()
            .flex()
            .gap(px(S3))
            .child(box_(rows_title.to_owned()).children(counts))
            .child(self.columns_box(palette, box_))
            .child(self.rows_box(palette, box_))
    }

    /// How the rows compare, in the summary's card.
    fn rows_box(&self, palette: &Palette, box_: impl Fn(String) -> Div) -> Div {
        let [left, right] = &self.sides;
        let query = matches!(self.what, What::Query(_));
        let key = left
            .read()
            .and_then(|r| r.key.as_deref())
            .or_else(|| right.read().and_then(|r| r.key.as_deref()));
        let title = match (query, key) {
            (true, _) => format!("The first {FIRST} rows, in the order each returned them"),
            (false, Some(key)) => format!("The {NEWEST} newest by {key}"),
            (false, None) => "The newest rows".to_owned(),
        };
        let how = if query {
            "Run read-only in a session of its own on each, then rolled back. Nothing is written."
        } else {
            "Read once from each place's own session. Nothing is written."
        };
        box_(title)
            .child(match (&self.compared, query || key.is_some()) {
                (Some(compared), true) => div().body().tabular().child(said(
                    compare::tally(&compared.lines),
                    (&left.saved.environment.name, &right.saved.environment.name),
                )),
                (Some(_), false) => div()
                    .small()
                    .child("No key this login can read: rows can't be matched."),
                (None, _) => div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(self.waiting()),
            })
            .child(div().small().text_color(rgb(palette.muted)).child(how))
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

    /// One side's rows, lined up with the other's.
    fn side_rows(&self, at: usize, palette: &Palette, cx: &Context<Self>) -> Div {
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
                    .child(format!(
                        "{}{when}",
                        if side.saved.host.is_empty() {
                            windows::place_of(&side.saved)
                        } else {
                            // The element's own copy.
                            side.saved.host.to_string()
                        }
                    )),
            );
        let note =
            |text: String, ink: u32| div().p(px(S3)).small().text_color(rgb(ink)).child(text);
        let body = match (&side.state, &self.compared) {
            (State::Failed(error), _) => note(error.to_string(), palette.danger),
            (State::Reading { .. }, _) => note("Reading…".to_owned(), palette.muted),
            (State::Held { field, wrong, .. }, _) => Self::held(side, field, *wrong, palette, cx),
            (State::Read(_), None) => note(self.waiting(), palette.muted),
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

    /// A protected side's guard: the query runs there once its database's
    /// name is typed.
    fn held(
        side: &Side,
        field: &Entity<TextField>,
        wrong: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = side.saved.id;
        let env = &side.saved.environment.name;
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S3))
            .child(div().body().semibold().child(format!("Not run on {env}")))
            .child(div().small().child(format!(
                "Type {} to run it there, read-only and rolled back.",
                side.saved.database
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().flex_1().child(field.clone()))
                    .child(
                        Button::new(
                            ("compare-run", u64::try_from(id).unwrap_or_default()),
                            "Run",
                        )
                        .small()
                        .kind(Kind::Primary)
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| view.run_named(id, cx))),
                    ),
            )
            .when(wrong, |d| {
                d.child(
                    div()
                        .small()
                        .text_color(rgb(palette.danger))
                        .child(format!("That isn't {}'s name.", side.saved.database)),
                )
            })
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
                .child(div().size(px(10.)).rounded(px(RADIUS_SMALL)).bg(rgb(color)))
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

/// How the lines compare, in words: "1 only on production · 2 differ ·
/// 5 match".
fn said(tally: Tally, (left, right): (&str, &str)) -> String {
    let only = |n: usize, env: &str| (n > 0).then(|| format!("{n} only on {env}"));
    [
        only(tally.only_left, left),
        only(tally.only_right, right),
        Some(format!("{} differ", tally.differ)),
        Some(format!("{} match", tally.same)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// One side's read of a table: its details, then its newest rows by key.
async fn read_table(connection: &Connection, schema: &str, name: &str) -> Result<Read, String> {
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
            order: Vec::new(),
            at: SystemTime::now(),
        });
    };
    let key: Vec<&str> = source.key.columns.iter().map(|c| &*c.name).collect();
    let key = key.join(", ");
    let order = source
        .key
        .columns
        .iter()
        .map(|c| KeyOrder::of(&c.type_name))
        .collect();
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
            let key = sequelizer_engine::rows::key_of(page, row, &newest.key_at)?;
            Some(compare::Row {
                key,
                cells: cells_of(page, row, newest.columns.len()),
            })
        })
        .collect();
    Ok(Read {
        estimate,
        columns,
        rows,
        key: Some(key),
        order,
        at: SystemTime::now(),
    })
}

/// One side's read of a query: its first rows, read-only.
async fn read_query(connection: &Connection, sql: &str) -> Result<Read, String> {
    let (columns, page) = connection
        .read_only_rows(sql, FIRST)
        .await
        .map_err(|error| error.to_string())?;
    let rows = (0..page.rows())
        .map(|row| compare::Row {
            key: Box::new([]),
            cells: cells_of(&page, row, columns.len()),
        })
        .collect();
    let columns = columns
        .iter()
        .map(|c| compare::Column {
            // The comparison's own copies.
            name: c.name.clone(),
            type_name: c.type_name.clone(),
        })
        .collect();
    Ok(Read {
        estimate: None,
        columns,
        rows,
        key: None,
        order: Vec::new(),
        at: SystemTime::now(),
    })
}

/// Row `row`'s cells, `None` for null; a long value as much as was read.
fn cells_of(
    page: &sequelizer_engine::result::Page,
    row: usize,
    columns: usize,
) -> Box<[Option<Box<str>>]> {
    (0..columns)
        .map(|column| match page.cell(row, column) {
            Some(Cell::Text { text, .. }) => Some(Box::from(text)),
            Some(Cell::Null) | None => None,
        })
        .collect()
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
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
                    .child(self.side_rows(0, palette, cx))
                    .child(self.side_rows(1, palette, cx)),
            )
            .child(Self::legend(palette))
    }
}

impl super::Shell {
    /// Compare with…: the active tab's table, or its statement under the
    /// cursor, here and on the next environment (the one before, for the
    /// last).
    pub(super) fn compare_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let what = if let Some(object) = tab.object.as_ref() {
            let Some(view) = object.table() else {
                return;
            };
            let (schema, name) = view.read(cx).names();
            What::Table {
                // The comparison's own copies of the names.
                schema: schema.into(),
                name: name.into(),
            }
        } else {
            let editor = tab.editor.read(cx);
            let Some(range) = editor.statement() else {
                return;
            };
            // The comparison's own copy of the statement.
            What::Query(editor.slice(range).trim().into())
        };
        self.open_compare(what, window, cx);
    }

    /// `SEQUELIZER_DEV_COMPARE`'s table or query, once the window can open
    /// tabs.
    pub(super) fn open_pending_compare(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(what) = self.pending_compare.take() {
            cx.defer_in(window, move |shell, window, cx| {
                shell.open_compare(what, window, cx);
            });
        }
    }

    /// A Compare tab for `what`: this environment on the left, the next
    /// one in the pipeline on the right.
    fn open_compare(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let Some(here) = &self.saved else {
            return;
        };
        // On another database than its own, its other environments have
        // nothing that matches what is open here.
        let elsewhere = self.link.connection().is_some() && self.on_its_own().is_none();
        if elsewhere {
            return;
        }
        let siblings = &self.siblings;
        let at = siblings.iter().position(|s| s.id == here.id);
        let later = at.and_then(|at| siblings.iter().skip(at + 1).find(|s| !s.replica));
        let earlier = at.and_then(|at| siblings.iter().take(at).rev().find(|s| !s.replica));
        let Some(other) = later.or(earlier) else {
            return;
        };
        // The view's own copies of both connections' settings; the
        // database's environments are shared.
        let sides = (here.clone(), other.clone());
        let others = Rc::clone(siblings);
        let view = cx.new(|cx| CompareView::new(what, sides, others, cx));
        // The table's name or "Query", and beside it the two environments.
        let title = view.read(cx).tab_title();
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
