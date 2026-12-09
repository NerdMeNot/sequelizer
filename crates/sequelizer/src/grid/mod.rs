//! A statement's result: rows in a grid read a page at a time, or what a
//! statement without rows did, or why it failed.
//!
//! Only the rows and columns on screen are drawn, and only the pages near
//! them are held (see [`cache`]); a million-row result costs what a screen
//! of it costs, plus a bounded cache.

mod cache;
mod element;
mod selection;

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, ClipboardItem, Context, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollWheelEvent,
    SharedString, Styled, Task, Window, div, point, prelude::*, px, rgb,
};
use sequelizer_pg::{Cell, Outcome, ResultColumn};

use crate::assets::Icon;
use crate::db::Connection;
use crate::io::Io;
use crate::theme::size::{ICON, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{icon, keys_chip};
use crate::units;
use cache::{PAGE_ROWS, Pages};
use element::{GridElement, Layout};
use selection::{At, Selection};

gpui::actions!(
    results,
    [
        Copy,
        CopyWithNames,
        SelectAll,
        SelectRows,
        Unselect,
        Up,
        Down,
        Left,
        Right,
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        First,
        Last,
    ]
);

const CONTEXT: &str = "ResultGrid";

/// The result's keys: spreadsheet conventions on macOS.
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-shift-c", CopyWithNames, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("shift-space", SelectRows, c),
        KeyBinding::new("escape", Unselect, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("cmd-up", First, c),
        KeyBinding::new("cmd-down", Last, c),
    ]);
}

/// What the result area shows.
enum State {
    Empty,
    Running {
        started: Instant,
        _task: Task<()>,
        /// Redraws the elapsed time while the statement runs.
        _tick: Task<()>,
    },
    Rows(Box<Rows>),
    Done {
        rows: Option<u64>,
        took: Duration,
    },
    Failed {
        failure: Box<Failure>,
        took: Duration,
    },
}

/// The server's error, with what it knows and where it is in the editor.
struct Failure {
    message: Box<str>,
    code: Option<Box<str>>,
    hint: Option<Box<str>>,
    at: Option<Placed>,
}

/// Where the editor's statement starts: line and column, counted from 1.
pub type Start = (usize, usize);

/// A point in a statement: its byte offset within it, and its line and
/// column in the editor, counted from 1 with the column in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub offset: usize,
    pub line: usize,
    pub column: usize,
}

/// Places the server's error position, a count of characters into `sql`,
/// in the editor whose statement starts at `start`.
fn place(sql: &str, characters: usize, start: Start) -> Option<Placed> {
    let offset = sql
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(sql.len()))
        .nth(characters)?;
    let before = sql.get(..offset)?;
    let (line, column) = match before.rfind('\n') {
        Some(newline) => (
            start.0 + before.matches('\n').count(),
            before.get(newline + 1..)?.chars().count() + 1,
        ),
        None => (start.0, start.1 + before.chars().count()),
    };
    Some(Placed {
        offset,
        line,
        column,
    })
}

/// What the results panel's header says about the result.
pub struct Summary {
    pub text: String,
    pub failed: bool,
    /// Rows are still being read and nobody has counted them: offer to.
    pub countable: bool,
    pub counting: bool,
}

/// An open result being browsed.
struct Rows {
    /// Every row came back with the first page.
    complete: bool,
    connection: Connection,
    columns: Box<[ResultColumn]>,
    pages: Pages,
    took: Duration,
    /// The fetch in flight, if any: one at a time keeps the queue short.
    fetching: Option<Task<()>>,
    /// Rows drawn last frame, which decides what to fetch.
    visible: Range<u64>,
    scroll: Point<Pixels>,
    /// Set by the element once it knows the viewport and font.
    metrics: Option<element::Metrics>,
    fetches: u32,
    bench: Option<Bench>,
    /// When the person last scrolled or a page arrived.
    active: Instant,
    /// Ends the cursor's transaction after [`IDLE`] without activity.
    idle: Task<()>,
    /// Why the server's cursor is gone, once it is: the pages held stay.
    released: Option<Released>,
    counting: Option<Task<()>>,
    selection: Option<Selection>,
    /// Where the body and its columns were drawn last frame, for the mouse.
    layout: Option<Layout>,
    /// A drag from a cell is extending the selection.
    dragging: bool,
    /// What the last copy did, shown in the header until the selection
    /// changes.
    note: Option<Box<str>>,
}

/// Why a result can no longer read further rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    /// Nobody browsed it for [`IDLE`].
    Idle,
    /// Another statement ran on the same connection, which holds one
    /// cursor at a time.
    AnotherRan,
}

/// How often the running time is redrawn: tenths of a second show.
const TICK: Duration = Duration::from_millis(100);

/// How long an open result may sit unbrowsed before its transaction ends.
/// An open cursor holds a snapshot and `ACCESS SHARE` locks, which would
/// block a colleague's `ALTER TABLE`; a forgotten tab must not do that.
const IDLE: Duration = Duration::from_secs(60);

/// `SEQUELIZER_BENCH_GRID=1`: scroll through the result by itself, time
/// every frame's layout, print the numbers and quit. For the resource
/// baselines, never in normal use.
#[derive(Debug, Default)]
pub struct Bench {
    frame: u32,
    frames: Vec<Duration>,
    jumps: u64,
    /// How long each page fetch took.
    fetch_times: Vec<Duration>,
    /// When the bench asked for the count, and how long it took.
    counted: Option<Instant>,
    count_took: Option<Duration>,
}

/// How many frames the bench draws.
const BENCH_FRAMES: u32 = 900;

/// What the result area tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultEvent {
    /// A statement finished: how long it took, the rows it returned or
    /// changed when known, and the server's error with where in the
    /// statement it was found. `paged` when rows came back and are read
    /// a page at a time, so `took` is the first page's.
    Finished {
        took: Duration,
        rows: Option<u64>,
        paged: bool,
        error: Option<(Box<str>, Option<usize>)>,
    },
    /// What [`ResultGrid::summary`] says changed: a page arrived, the rows
    /// were counted, or the cursor was released.
    Changed,
}

impl gpui::EventEmitter<ResultEvent> for ResultGrid {}

pub struct ResultGrid {
    state: State,
    focus: FocusHandle,
    appearance: Appearance,
}

impl Focusable for ResultGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl ResultGrid {
    pub fn new(cx: &Context<Self>) -> Self {
        Self {
            state: State::Empty,
            focus: cx.focus_handle(),
            appearance: Appearance::default(),
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    pub const fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    /// Runs `sql` on `connection`, replacing what was shown.
    pub fn run(
        &mut self,
        connection: &Connection,
        sql: &str,
        start: Start,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        // Kept to place the server's error in the editor.
        let text: Box<str> = sql.into();
        let running = connection.run(sql, PAGE_ROWS);
        // The handle travels into the task; a clone is a queue reference.
        let connection = connection.clone();
        let task = cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |grid, cx| {
                let took = started.elapsed();
                let finished = match &outcome {
                    Ok(Outcome::Rows(open)) => ResultEvent::Finished {
                        took,
                        rows: open.len,
                        paged: true,
                        error: None,
                    },
                    Ok(Outcome::Done { rows }) => ResultEvent::Finished {
                        took,
                        rows: *rows,
                        paged: false,
                        error: None,
                    },
                    Err(error) => ResultEvent::Finished {
                        took,
                        rows: None,
                        paged: false,
                        error: Some((
                            error.to_string().into(),
                            error
                                .position()
                                .and_then(|at| place(&text, at, start))
                                .map(|placed| placed.offset),
                        )),
                    },
                };
                grid.state = match outcome {
                    Ok(Outcome::Rows(open)) => State::Rows(Box::new(Rows {
                        complete: open.len.is_some(),
                        connection,
                        columns: open.columns,
                        pages: Pages::new(open.first, open.len),
                        took,
                        fetching: None,
                        visible: 0..0,
                        scroll: Point::default(),
                        metrics: None,
                        fetches: 0,
                        bench: std::env::var_os("SEQUELIZER_BENCH_GRID").map(|_| Bench::default()),
                        active: Instant::now(),
                        idle: Self::watch_idle(IDLE, cx),
                        released: None,
                        counting: None,
                        selection: None,
                        layout: None,
                        dragging: false,
                        note: None,
                    })),
                    Ok(Outcome::Done { rows }) => State::Done { rows, took },
                    Err(error) => State::Failed {
                        failure: Box::new(Failure {
                            message: error.to_string().into(),
                            code: error.sql_state().map(Into::into),
                            hint: error.hint().map(Into::into),
                            at: error.position().and_then(|at| place(&text, at, start)),
                        }),
                        took,
                    },
                };
                cx.emit(finished);
                cx.notify();
            })
            // The grid closed before the reply: nobody to show it to.
            .ok();
        });
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // The grid closed: nothing left to redraw.
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        self.state = State::Running {
            started,
            _task: task,
            _tick: tick,
        };
        cx.notify();
    }

    /// Gives up the server's cursor because another statement is about to
    /// run on the same connection, which replaces it. The pages held stay
    /// on screen; nothing more is fetched. Nothing is sent: the
    /// next statement closes the cursor itself.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        if let State::Rows(rows) = &mut self.state
            && rows.released.is_none()
        {
            // A count already queued still answers: it ran on this cursor.
            rows.released = Some(Released::AnotherRan);
            rows.pages.stop();
            cx.emit(ResultEvent::Changed);
            cx.notify();
        }
    }

    /// Closes the server's cursor if this result still holds it: its tab is
    /// closing, and an open cursor would hold its snapshot and locks until
    /// the next statement. Only the cursor's owner may call this: the
    /// connection has one cursor, whoever opened it.
    pub fn close(&mut self, cx: &Context<Self>) {
        if let State::Rows(rows) = &mut self.state
            && rows.released.is_none()
        {
            rows.released = Some(Released::Idle);
            rows.pages.stop();
            // Failing to close is reported by the connection's next statement.
            let closing = rows.connection.close_rows();
            cx.background_spawn(async move {
                closing.await.ok();
            })
            .detach();
        }
    }

    /// Stops the running statement.
    pub fn cancel(&self, connection: &Connection, cx: &App) {
        if self.is_running() {
            // The reply comes back as the statement's own error (57014).
            drop(connection.cancel(cx.global::<Io>()));
        }
    }

    /// Asks for the next missing page near `visible`, if none is in flight.
    fn fetch_more(&mut self, cx: &Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if rows.fetching.is_some() || rows.released.is_some() {
            return;
        }
        let Some(index) = rows.pages.next(&rows.visible) else {
            return;
        };
        rows.pages.begin(index);
        rows.fetches += 1;
        let (start, count) = Pages::request(index);
        let fetch = rows.connection.fetch(start, count, rows.columns.len());
        let asked = Instant::now();
        rows.fetching = Some(cx.spawn(async move |this, cx| {
            let page = fetch.await;
            this.update(cx, |grid, cx| {
                if let State::Rows(rows) = &mut grid.state {
                    rows.fetching = None;
                    rows.active = Instant::now();
                    if let Some(bench) = rows.bench.as_mut() {
                        bench.fetch_times.push(asked.elapsed());
                    }
                    match page {
                        Ok(page) => rows.pages.insert(index, page, &rows.visible),
                        Err(error) => {
                            rows.pages.failed(index);
                            grid.state = State::Failed {
                                failure: Box::new(Failure {
                                    message: error.to_string().into(),
                                    code: error.sql_state().map(Into::into),
                                    hint: error.hint().map(Into::into),
                                    at: None,
                                }),
                                took: Duration::ZERO,
                            };
                            cx.emit(ResultEvent::Changed);
                            cx.notify();
                            return;
                        }
                    }
                }
                grid.fetch_more(cx);
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Called by the element each frame with the rows it drew.
    fn seen(&mut self, visible: Range<u64>, metrics: element::Metrics, cx: &Context<Self>) {
        if let State::Rows(rows) = &mut self.state {
            let moved = rows.visible != visible;
            if moved {
                rows.active = Instant::now();
            }
            rows.visible = visible;
            rows.metrics = Some(metrics);
            if moved {
                self.fetch_more(cx);
            }
        }
    }

    /// Fires after `wait`; ends the result's transaction if nothing has
    /// happened since, otherwise waits out the rest.
    fn watch_idle(wait: Duration, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |grid, cx| {
                let State::Rows(rows) = &mut grid.state else {
                    return;
                };
                let quiet = rows.active.elapsed();
                if quiet < IDLE {
                    rows.idle = Self::watch_idle(IDLE.saturating_sub(quiet), cx);
                    return;
                }
                rows.released = Some(Released::Idle);
                rows.pages.stop();
                // The pages held stay on screen; failing to close is
                // reported by the connection's next statement.
                let closing = rows.connection.close_rows();
                cx.spawn(async move |_, _| {
                    closing.await.ok();
                })
                .detach();
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        })
    }

    /// Counts the result's rows: the server runs the query to its end.
    /// Counts the rows of a result still being read, on the server.
    pub fn count(&mut self, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if rows.counting.is_some() || rows.released.is_some() || rows.pages.len().is_some() {
            return;
        }
        let counting = rows.connection.count();
        rows.counting = Some(cx.spawn(async move |this, cx| {
            let counted = counting.await;
            this.update(cx, |grid, cx| {
                if let State::Rows(rows) = &mut grid.state {
                    rows.counting = None;
                    rows.active = Instant::now();
                    if let Ok(len) = counted {
                        rows.pages.set_len(len);
                    }
                    if let Some(bench) = rows.bench.as_mut() {
                        bench.count_took = bench.counted.map(|at| at.elapsed());
                    }
                }
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        }));
        cx.emit(ResultEvent::Changed);
        cx.notify();
    }

    /// Replaces the selection with what `change` makes of it, keeps its
    /// head in view, and clears the last copy's note.
    fn select(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(Option<Selection>, selection::Bounds) -> Option<Selection>,
    ) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let bounds = selection::Bounds {
            rows: rows.pages.extent(),
            columns: rows.columns.len(),
        };
        if bounds.rows == 0 || bounds.columns == 0 {
            return;
        }
        rows.selection = change(rows.selection, bounds);
        rows.active = Instant::now();
        if rows.note.take().is_some() {
            cx.emit(ResultEvent::Changed);
        }
        if let (Some(selection), Some(metrics), Some(layout)) =
            (rows.selection, rows.metrics, rows.layout.as_ref())
        {
            rows.scroll = metrics.clamp(
                layout.reveal(selection.head(), rows.scroll, metrics.row_height),
                rows.pages.extent(),
            );
        }
        cx.notify();
    }

    /// An arrow: moves the selection, or with shift grows it. With nothing
    /// selected, the first cell is.
    fn step(&mut self, rows: i64, columns: i64, grow: bool, cx: &mut Context<Self>) {
        self.select(cx, |selection, bounds| {
            Some(match selection {
                None => Selection::at(At { row: 0, column: 0 }),
                Some(s) if grow => s.grown(rows, columns, bounds),
                Some(s) => s.moved(rows, columns, bounds),
            })
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(cell) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.hit(event.position, rows.scroll, rows.pages.extent()))
        else {
            return;
        };
        rows.dragging = true;
        let extend = event.modifiers.shift;
        self.select(cx, |selection, _| match selection {
            Some(s) if extend => Some(s.extended_to(cell)),
            _ => Some(Selection::at(cell)),
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if !rows.dragging || event.pressed_button != Some(MouseButton::Left) {
            rows.dragging = false;
            return;
        }
        let Some(cell) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.hit(event.position, rows.scroll, rows.pages.extent()))
        else {
            return;
        };
        if rows.selection.is_some_and(|s| s.head() != cell) {
            self.select(cx, |selection, _| selection.map(|s| s.extended_to(cell)));
        }
    }

    /// Copies the selected cells as tab-separated lines, which spreadsheets
    /// and editors paste as rows and columns. Every selected row must be
    /// held: a row not read yet is not guessed at.
    fn copy(&mut self, names: bool, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(selection) = rows.selection else {
            return;
        };
        let note = match copied(rows, selection, names) {
            Ok((text, cut)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                let what = if selection.is_one_cell() {
                    "Copied the value".to_owned()
                } else {
                    format!(
                        "Copied {}",
                        units::count(selection.row_count(), "row", "rows")
                    )
                };
                match cut {
                    0 => what,
                    n => format!(
                        "{what}; {} over {} KB cut",
                        units::count(n, "value", "values"),
                        sequelizer_pg::results::CELL_LIMIT / 1024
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

    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(metrics) = rows.metrics else {
            return;
        };
        let delta = event.delta.pixel_delta(metrics.row_height);
        rows.scroll = metrics.clamp(
            point(rows.scroll.x - delta.x, rows.scroll.y - delta.y),
            rows.pages.extent(),
        );
        cx.notify();
    }
}

impl ResultGrid {
    /// What the panel's header says about the result, once there is one.
    pub fn summary(&self) -> Option<Summary> {
        let quiet = |text: String| Summary {
            text,
            failed: false,
            countable: false,
            counting: false,
        };
        match &self.state {
            State::Empty | State::Running { .. } => None,
            State::Done { rows, took } => Some(quiet(match rows {
                Some(n) => format!(
                    "{} · {}",
                    units::count(*n, "row affected", "rows affected"),
                    units::duration(*took)
                ),
                None => format!("done in {}", units::duration(*took)),
            })),
            State::Failed { took, .. } => Some(Summary {
                failed: true,
                ..quiet(format!("failed after {}", units::duration(*took)))
            }),
            State::Rows(rows) if rows.note.is_some() => {
                Some(quiet(rows.note.as_deref().unwrap_or_default().to_owned()))
            }
            State::Rows(rows) => {
                let took = units::duration(rows.took);
                let text = match (rows.pages.len(), &rows.counting) {
                    (Some(n), _) if rows.complete => {
                        format!("{} · {took}", units::count(n, "row", "rows"))
                    }
                    (Some(n), _) => {
                        format!("{} · first page in {took}", units::count(n, "row", "rows"))
                    }
                    (None, Some(_)) => format!("counting… · first page in {took}"),
                    (None, None) => format!(
                        "{}+ rows · first page in {took}",
                        units::grouped(rows.pages.furthest())
                    ),
                };
                let text = match rows.released {
                    None => text,
                    Some(Released::Idle) => {
                        format!("{text} · released after a minute idle: run again to read further")
                    }
                    Some(Released::AnotherRan) => {
                        format!("{text} · released when another tab ran: run again to read further")
                    }
                };
                Some(Summary {
                    countable: rows.pages.len().is_none()
                        && rows.counting.is_none()
                        && rows.released.is_none(),
                    counting: rows.counting.is_some(),
                    ..quiet(text)
                })
            }
        }
    }
}

impl Render for ResultGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body();
        match &self.state {
            // Nothing has run: the surface waits, as the boards draw it.
            State::Empty => base,
            State::Running { started, .. } => base.child(
                notice()
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .tabular()
                            .child(div().semibold().child("Running"))
                            .child(div().text_color(rgb(palette.muted)).child("·"))
                            .child(div().semibold().child(seconds(started.elapsed()))),
                    )
                    .child(
                        div()
                            .id("cancel")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .text_color(rgb(palette.accent))
                            .child("Cancel")
                            .child(keys_chip("⌘.", palette, false))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::Cancel), cx);
                            }),
                    ),
            ),
            State::Done { rows, .. } => {
                base.child(notice().child(icon(Icon::Check, ICON, palette.ok)).child(
                    div().semibold().child(match rows {
                        Some(n) => units::count(*n, "row affected", "rows affected"),
                        None => "Done".to_owned(),
                    }),
                ))
            }
            State::Failed { failure, .. } => base.child(failed(failure, palette)),
            State::Rows(_) => base
                .key_context(CONTEXT)
                .on_action(cx.listener(|grid, _: &Copy, _, cx| grid.copy(false, cx)))
                .on_action(cx.listener(|grid, _: &CopyWithNames, _, cx| grid.copy(true, cx)))
                .on_action(cx.listener(|grid, _: &SelectAll, _, cx| {
                    grid.select(cx, |_, bounds| Some(Selection::all(bounds)));
                }))
                .on_action(cx.listener(|grid, _: &SelectRows, _, cx| {
                    grid.select(cx, |s, _| s.map(Selection::whole_rows));
                }))
                .on_action(cx.listener(|grid, _: &Unselect, _, cx| grid.select(cx, |_, _| None)))
                .on_action(cx.listener(|grid, _: &Up, _, cx| grid.step(-1, 0, false, cx)))
                .on_action(cx.listener(|grid, _: &Down, _, cx| grid.step(1, 0, false, cx)))
                .on_action(cx.listener(|grid, _: &Left, _, cx| grid.step(0, -1, false, cx)))
                .on_action(cx.listener(|grid, _: &Right, _, cx| grid.step(0, 1, false, cx)))
                .on_action(cx.listener(|grid, _: &SelectUp, _, cx| grid.step(-1, 0, true, cx)))
                .on_action(cx.listener(|grid, _: &SelectDown, _, cx| grid.step(1, 0, true, cx)))
                .on_action(cx.listener(|grid, _: &SelectLeft, _, cx| grid.step(0, -1, true, cx)))
                .on_action(cx.listener(|grid, _: &SelectRight, _, cx| grid.step(0, 1, true, cx)))
                .on_action(cx.listener(|grid, _: &First, _, cx| grid.step(i64::MIN, 0, false, cx)))
                .on_action(cx.listener(|grid, _: &Last, _, cx| grid.step(i64::MAX, 0, false, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .on_scroll_wheel(cx.listener(Self::scroll_wheel))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                        .on_mouse_move(cx.listener(Self::mouse_move))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|grid, _, _, _| {
                                if let State::Rows(rows) = &mut grid.state {
                                    rows.dragging = false;
                                }
                            }),
                        )
                        .child(GridElement::new(cx.entity())),
                ),
        }
    }
}

/// The selection as tab-separated lines, NULL as an empty field, and how
/// many values were cut; or how many selected rows are not held.
fn copied(rows: &Rows, selection: Selection, names: bool) -> Result<(String, u64), u64> {
    let columns = selection.columns(rows.columns.len());
    let missing = selection
        .rows()
        .filter(|row| rows.pages.row(*row).is_none())
        .count();
    if missing > 0 {
        return Err(u64::try_from(missing).unwrap_or(u64::MAX));
    }
    let mut text = String::new();
    let mut cut = 0;
    if names {
        let line: Vec<_> = columns
            .clone()
            .filter_map(|c| rows.columns.get(c))
            .map(|c| selection::field(&c.name))
            .collect();
        text.push_str(&line.join("\t"));
        text.push('\n');
    }
    for row in selection.rows() {
        let Some((page, within)) = rows.pages.row(row) else {
            continue;
        };
        for (i, column) in columns.clone().enumerate() {
            if i > 0 {
                text.push('\t');
            }
            if let Some(Cell::Text {
                text: value,
                cut: was_cut,
            }) = page.cell(within, column)
            {
                cut += u64::from(was_cut);
                text.push_str(&selection::field(value));
            }
        }
        text.push('\n');
    }
    if selection.is_one_cell() && !names {
        // One value pastes as itself, not as a line.
        text.pop();
    }
    Ok((text, cut))
}

/// The server's error as the boards set it: what and where in red, the
/// server's hint in its own words, then where it is marked.
fn failed(failure: &Failure, palette: &Palette) -> impl IntoElement {
    let code = failure
        .code
        .as_ref()
        .map(|code| format!(" ({code})"))
        .unwrap_or_default();
    let place = failure
        .at
        .map(|at| format!(" · line {}, column {}", at.line, at.column))
        .unwrap_or_default();
    let headline = format!("ERROR: {}{code}{place}", failure.message);
    div()
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .semibold()
                .text_color(rgb(palette.danger))
                .child(headline),
        )
        .children(failure.hint.as_ref().map(|hint| {
            div()
                .mono()
                // Shown text is owned by the element.
                .child(SharedString::from(format!("HINT: {hint}")))
        }))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(if failure.at.is_some() {
                    "The statement changed nothing. Its error is underlined in the editor."
                } else {
                    "The statement changed nothing."
                }),
        )
}

/// A line of state over the empty result area.
fn notice() -> gpui::Div {
    div().p(px(S4)).flex().items_center().gap(px(S3))
}

/// A running time in seconds with one decimal: it changes ten times a
/// second, so whole milliseconds would only blur.
fn seconds(took: Duration) -> String {
    let tenths = took.as_millis() / 100;
    format!("{}.{} s", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::{Placed, place, seconds};

    #[test]
    fn an_error_is_placed_by_characters_on_the_editors_lines() {
        // The statement starts on line 3, column 5 of the editor.
        let sql = "SELECT 'café',\n  nope";
        let at = sql.chars().position(|c| c == 'n').unwrap();
        assert_eq!(
            place(sql, at, (3, 5)),
            Some(Placed {
                offset: sql.find("nope").unwrap(),
                line: 4,
                column: 3,
            })
        );
        // On the statement's first line the column counts from its start.
        let first = "SELECT é, nope";
        let at = first.chars().position(|c| c == 'n').unwrap();
        assert_eq!(
            place(first, at, (3, 5)).map(|p| (p.offset, p.line, p.column)),
            Some((first.find("nope").unwrap(), 3, 15))
        );
        // A position past the text is nowhere.
        assert_eq!(place("SELECT", 99, (1, 1)), None);
    }

    #[test]
    fn the_running_time_shows_tenths() {
        assert_eq!(seconds(std::time::Duration::from_millis(2_149)), "2.1 s");
        assert_eq!(seconds(std::time::Duration::from_millis(80)), "0.0 s");
    }
}
