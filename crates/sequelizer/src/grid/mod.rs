//! A statement's result: rows in a grid read a page at a time, or what a
//! statement without rows did, or why it failed.
//!
//! Only the rows and columns on screen are drawn, and only the pages near
//! them are held (see [`cache`]); a million-row result costs what a screen
//! of it costs, plus a bounded cache.

mod cache;
mod element;

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, FocusHandle, Focusable, IntoElement, ParentElement, Pixels, Point, Render,
    ScrollWheelEvent, SharedString, Styled, Task, Window, div, point, prelude::*, px, rgb,
};
use sequelizer_pg::{Outcome, ResultColumn};

use crate::assets::Icon;
use crate::db::Connection;
use crate::io::Io;
use crate::theme::size::{ICON, ICON_SMALL, S1, S2, S3, S4, STATUS};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon, keys_chip};
use crate::units;
use cache::{PAGE_ROWS, Pages};
use element::GridElement;

/// What the result area shows.
enum State {
    Empty,
    Running {
        _task: Task<()>,
    },
    Rows(Box<Rows>),
    Done {
        rows: Option<u64>,
        took: Duration,
    },
    Failed {
        message: Box<str>,
        position: Option<usize>,
        took: Duration,
    },
}

/// An open result being browsed.
struct Rows {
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
    pub fn run(&mut self, connection: &Connection, sql: &str, cx: &mut Context<Self>) {
        let started = Instant::now();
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
                        error: Some((error.to_string().into(), error.position())),
                    },
                };
                grid.state = match outcome {
                    Ok(Outcome::Rows(open)) => State::Rows(Box::new(Rows {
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
                    })),
                    Ok(Outcome::Done { rows }) => State::Done { rows, took },
                    Err(error) => State::Failed {
                        message: error.to_string().into(),
                        position: error.position(),
                        took,
                    },
                };
                cx.emit(finished);
                cx.notify();
            })
            // The grid closed before the reply: nobody to show it to.
            .ok();
        });
        self.state = State::Running { _task: task };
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
                                message: error.to_string().into(),
                                position: None,
                                took: Duration::ZERO,
                            };
                            cx.notify();
                            return;
                        }
                    }
                }
                grid.fetch_more(cx);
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
                // The pages held stay on screen; failing to close is
                // reported by the connection's next statement.
                let closing = rows.connection.close_rows();
                cx.spawn(async move |_, _| {
                    closing.await.ok();
                })
                .detach();
                cx.notify();
            })
            .ok();
        })
    }

    /// Counts the result's rows: the server runs the query to its end.
    fn count(&mut self, cx: &mut Context<Self>) {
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
                cx.notify();
            })
            .ok();
        }));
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
            State::Empty => base.child(empty(palette)),
            State::Running { .. } => base.child(
                notice(palette)
                    .child(icon(Icon::Play, ICON, palette.accent))
                    .child(div().semibold().child("Running…"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_color(rgb(palette.muted))
                            .small()
                            .child(keys_chip("⌘.", palette, false))
                            .child("cancels"),
                    ),
            ),
            State::Done { rows, took } => base.child(
                notice(palette)
                    .child(icon(Icon::Check, ICON, palette.ok))
                    .child(div().semibold().child(match rows {
                        Some(n) => format!("{} affected", units::count(*n, "row", "rows")),
                        None => "Done".to_owned(),
                    }))
                    .child(
                        div()
                            .text_color(rgb(palette.muted))
                            .tabular()
                            .child(format!("in {}", units::duration(*took))),
                    ),
            ),
            State::Failed {
                message: text,
                position,
                took,
            } => base.child(
                div()
                    .p(px(S4))
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .pt(px(1.))
                            .child(icon(Icon::Alert, ICON, palette.danger)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .child(
                                div()
                                    .semibold()
                                    .text_color(rgb(palette.danger))
                                    .child(SharedString::from(text.to_string())),
                            )
                            .child(
                                div()
                                    .small()
                                    .tabular()
                                    .text_color(rgb(palette.muted))
                                    .child(match position {
                                        Some(_) => format!(
                                            "Marked in the editor. Failed after {}.",
                                            units::duration(*took)
                                        ),
                                        None => format!("Failed after {}.", units::duration(*took)),
                                    }),
                            ),
                    ),
            ),
            State::Rows(rows) => base
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .on_scroll_wheel(cx.listener(Self::scroll_wheel))
                        .child(GridElement::new(cx.entity())),
                )
                .child(footer(rows, palette, cx)),
        }
    }
}

/// Under the rows: how many, what they cost, and what can be done next.
fn footer(rows: &Rows, palette: &Palette, cx: &Context<ResultGrid>) -> gpui::Div {
    let countable =
        rows.pages.len().is_none() && rows.counting.is_none() && rows.released.is_none();
    let count = match (rows.pages.len(), &rows.counting) {
        (Some(n), _) => units::count(n, "row", "rows"),
        (None, Some(_)) => "Counting…".to_owned(),
        (None, None) => format!(
            "{}+ rows",
            units::grouped(rows.pages.extent() - u64::from(PAGE_ROWS))
        ),
    };
    let released = rows.released.map(|why| match why {
        Released::Idle => "Released after a minute idle: run again to read further",
        Released::AnotherRan => "Released when another tab ran: run again to read further",
    });
    let facts = format!(
        "{} · first page in {} · {} KiB held",
        units::count(
            u64::try_from(rows.columns.len()).unwrap_or(u64::MAX),
            "column",
            "columns"
        ),
        units::duration(rows.took),
        units::grouped(u64::try_from(rows.pages.weight() / 1024).unwrap_or(u64::MAX)),
    );
    let counting = rows.counting.is_some();
    div()
        .h(px(STATUS))
        .flex_none()
        .px(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.border))
        .caption()
        .tabular()
        .text_color(rgb(palette.muted))
        .child(
            div()
                .semibold()
                .text_color(rgb(palette.work_text))
                .child(count),
        )
        .child(facts)
        .children(released.map(|why| {
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .text_color(rgb(palette.staging))
                .child(icon(Icon::Alert, ICON_SMALL, palette.staging))
                .child(why)
        }))
        .child(div().flex_1())
        .when(countable, |d| {
            d.child(
                Button::new("count-rows", "Count rows")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|grid, _, _, cx| grid.count(cx))),
            )
        })
        .when(counting, |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(keys_chip("⌘.", palette, false))
                    .child("stops counting"),
            )
        })
}

/// A one-line state over the empty result area.
fn notice(palette: &Palette) -> gpui::Div {
    div()
        .p(px(S4))
        .flex()
        .items_center()
        .gap(px(S2))
        .text_color(rgb(palette.work_text))
}

/// Before the first run: what the area is for, and the keys that fill it.
fn empty(palette: &Palette) -> impl IntoElement {
    let key = |keys: &'static str, what: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .w(px(64.))
                    .flex()
                    .justify_end()
                    .child(keys_chip(keys, palette, false)),
            )
            .child(div().text_color(rgb(palette.muted)).child(what))
    };
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S3))
        .small()
        .child(
            div()
                .body()
                .semibold()
                .text_color(rgb(palette.muted))
                .child("Results show here"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(key("⌘↵", "runs the statement under the cursor"))
                .child(key("⌘.", "cancels a running statement"))
                .child(key("⌃Space", "suggests tables and columns")),
        )
}
