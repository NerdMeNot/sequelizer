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
    ScrollWheelEvent, Styled, Task, Window, div, point, prelude::*, px, rgb,
};
use sequelizer_pg::{Outcome, ResultColumn};

use crate::db::Connection;
use crate::io::Io;
use crate::theme::Appearance;
use cache::{PAGE_ROWS, Pages};
use element::GridElement;

/// What the result area shows.
enum State {
    Empty,
    Running {
        started: Instant,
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
    released: bool,
    counting: Option<Task<()>>,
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
    /// statement it was found.
    Finished {
        took: Duration,
        rows: Option<u64>,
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
                        error: None,
                    },
                    Ok(Outcome::Done { rows }) => ResultEvent::Finished {
                        took,
                        rows: *rows,
                        error: None,
                    },
                    Err(error) => ResultEvent::Finished {
                        took,
                        rows: None,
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
                        released: false,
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
        self.state = State::Running {
            started,
            _task: task,
        };
        cx.notify();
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
        if rows.fetching.is_some() || rows.released {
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
                rows.released = true;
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
        if rows.counting.is_some() || rows.released || rows.pages.len().is_some() {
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
            .text_sm();
        let footer = |text: String| {
            div()
                .h(px(26.))
                .px_3()
                .flex()
                .items_center()
                .border_t_1()
                .border_color(rgb(palette.border))
                .text_xs()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        let message = |text: String| {
            div()
                .flex_1()
                .p_3()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        match &self.state {
            State::Empty => base.child(message(
                "Cmd-Enter runs the statement under the cursor.".into(),
            )),
            State::Running { started, .. } => base.child(message(format!(
                "Running… {:.1} s. Cmd-. cancels.",
                started.elapsed().as_secs_f32()
            ))),
            State::Done { rows, took } => base.child(message(match rows {
                Some(n) => format!("Done: {n} rows affected, {} ms.", took.as_millis()),
                None => format!("Done, {} ms.", took.as_millis()),
            })),
            State::Failed {
                message: text,
                position,
                took,
            } => {
                let at =
                    position.map_or_else(String::new, |p| format!(" (at character {})", p + 1));
                base.child(message(format!("{text}{at}. {} ms.", took.as_millis())))
            }
            State::Rows(rows) => {
                let count = match (rows.pages.len(), &rows.counting) {
                    (Some(n), _) => format!("{n} rows"),
                    (None, Some(_)) => "Counting… (Cmd-. stops)".to_owned(),
                    (None, None) => format!(
                        "{}+ rows (click to count)",
                        rows.pages.extent() - u64::from(PAGE_ROWS)
                    ),
                };
                let released = if rows.released {
                    " · released after a minute idle: run again to read further"
                } else {
                    ""
                };
                let summary = format!(
                    "{count} · {} columns · first page in {} ms · {} pages held ({} KiB){released}",
                    rows.columns.len(),
                    rows.took.as_millis(),
                    rows.pages.held(),
                    rows.pages.weight() / 1024,
                );
                base.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .on_scroll_wheel(cx.listener(Self::scroll_wheel))
                        .child(GridElement::new(cx.entity())),
                )
                .child(
                    footer(summary)
                        .id("result-footer")
                        .cursor_pointer()
                        .on_click(cx.listener(|grid, _, _, cx| grid.count(cx))),
                )
            }
        }
    }
}
