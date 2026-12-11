//! A database's Overview, as the `2a Overview` board draws it: five
//! figures (size, busy, sessions, cache, replicas), where the space is and
//! the largest tables, what needs attention, and what changed recently.
//!
//! Everything is read from the server's statistics ([`Connection::overview`],
//! two round trips, no table rows) when the tab opens and on Refresh. Growth
//! a day comes from readings this Mac kept before (at most hourly), and
//! what changed from the catalogs it compared: both from the local store.
//! The screen offers no Admin action: it says what needs attention and
//! opens the table or statement concerned, or Admin's screen for it.

use std::time::{Duration, SystemTime};

use gpui::{
    Context, Div, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, ParentElement, Render,
    SharedString, Styled, Task, Window, div, prelude::*, px, relative, rgb,
};
use sequelizer_engine::overview::{Busy, Growth, Level, Overview, Signal, Standby};
use sequelizer_store::Scope;

use super::table::card;
use crate::db::Connection;
use crate::local::Local;
use crate::theme::size::{CARD_HEAD, CARD_ROW, RADIUS, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::units;

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OverviewEvent {
    /// Read it again.
    Refresh,
    /// Open this table's tab.
    OpenTable { schema: Box<str>, name: Box<str> },
    /// Open this text in a new query tab.
    OpenSql(String),
    /// Open Admin's Sessions and locks, where a blocker can be ended.
    OpenSessions,
}

enum Read {
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Box<Ready>),
    Failed(Box<str>),
}

/// What was read, with what this Mac kept.
struct Ready {
    overview: Overview,
    growth: Option<Growth>,
    changes: Vec<(SystemTime, Box<str>)>,
    at: SystemTime,
}

/// Who the view is for.
pub(super) struct Opened {
    /// The saved connection's name: the store keeps readings under it.
    pub(super) label: Box<str>,
    /// "PostgreSQL 16.4".
    pub(super) server: String,
    pub(super) appearance: Appearance,
}

pub(super) struct OverviewView {
    appearance: Appearance,
    focus: FocusHandle,
    label: Box<str>,
    database: SharedString,
    server: SharedString,
    read: Read,
}

impl EventEmitter<OverviewEvent> for OverviewView {}

impl Focusable for OverviewView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl OverviewView {
    pub(super) fn new(opened: Opened, cx: &Context<Self>) -> Self {
        Self {
            appearance: opened.appearance,
            focus: cx.focus_handle(),
            label: opened.label,
            database: SharedString::default(),
            server: opened.server.into(),
            read: Read::Failed("Not read yet.".into()),
        }
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// Reads the overview of `connection`'s database (another one,
    /// perhaps, after a switch), then the readings kept before it and the
    /// changes seen, and keeps this reading.
    pub(super) fn load(&mut self, label: &str, connection: &Connection, cx: &mut Context<Self>) {
        // The view's own copies, for its header and the store's job.
        if *self.label != *label {
            self.label = label.into();
        }
        self.database = SharedString::from(connection.database().to_owned());
        let reading = connection.overview();
        let (label, database): (Box<str>, Box<str>) =
            (Box::clone(&self.label), connection.database().into());
        let task = cx.spawn(async move |view, cx| {
            let overview = match reading.await {
                Ok(overview) => overview,
                Err(error) => {
                    view.update(cx, |view, cx| {
                        view.read = Read::Failed(error.to_string().into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let at = SystemTime::now();
            let kept = overview.reading(at);
            let asked = cx.update(|cx| {
                cx.global::<Local>().ask(move |store| {
                    let scope = Scope {
                        connection: &label,
                        database: &database,
                    };
                    // History that can't be read or kept only costs the
                    // growth and changes: the figures still show.
                    let baseline = store.baseline(scope, at).ok().flatten();
                    store.keep_reading(scope, &kept).ok();
                    let changes = store.structure_changes(scope, 6).unwrap_or_default();
                    (baseline, changes)
                })
            });
            let (baseline, changes) = asked.await.unwrap_or_default();
            let growth = baseline.and_then(|before| overview.growth(&before, at));
            view.update(cx, |view, cx| {
                view.read = Read::Ready(Box::new(Ready {
                    overview,
                    growth,
                    changes,
                    at,
                }));
                cx.notify();
            })
            .ok();
        });
        self.read = Read::Reading { _task: task };
        cx.notify();
    }

    /// Reads the structure changes again, once a catalog read kept new
    /// ones after this view read its own.
    pub(super) fn read_changes(&mut self, cx: &mut Context<Self>) {
        // The store job's own copies: it runs on the store's thread.
        let (label, database): (Box<str>, Box<str>) =
            (Box::clone(&self.label), self.database.as_ref().into());
        let asked = cx.global::<Local>().ask(move |store| {
            store
                .structure_changes(
                    Scope {
                        connection: &label,
                        database: &database,
                    },
                    6,
                )
                .ok()
        });
        cx.spawn(async move |view, cx| {
            let Some(Some(changes)) = asked.await else {
                return;
            };
            view.update(cx, |view, cx| {
                if let Read::Ready(ready) = &mut view.read {
                    ready.changes = changes;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The structure changes shown, a line each.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn changes(&self) -> Vec<String> {
        match &self.read {
            Read::Ready(ready) => ready
                .changes
                .iter()
                .map(|(_, what)| what.to_string())
                .collect(),
            Read::Reading { .. } | Read::Failed(_) => Vec::new(),
        }
    }

    fn header(&self, subtitle: &str, palette: &Palette, cx: &Context<Self>) -> Div {
        let reading = matches!(self.read, Read::Reading { .. });
        div()
            .flex_none()
            .px(px(S6))
            .pt(px(S4))
            .pb(px(S3))
            .flex()
            .items_start()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .truncate()
                            .child(format!("{} · {} · Overview", self.label, self.database)),
                    )
                    .child(
                        div()
                            .mono_headline()
                            .text_color(rgb(palette.work_text))
                            .truncate()
                            .child(self.database.clone()),
                    )
                    .child(
                        div()
                            .body()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .truncate()
                            .child(if reading {
                                "Reading the statistics…".to_owned()
                            } else {
                                subtitle.to_owned()
                            }),
                    ),
            )
            .child(
                Button::new("refresh-overview", "Refresh")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(reading)
                    .render(palette)
                    .debug_selector(|| "refresh-overview".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OverviewEvent::Refresh))),
            )
    }

    fn figures(screen: &Screen, palette: &Palette) -> impl IntoElement {
        let count = screen.figures.len();
        card(palette)
            .flex()
            .children(screen.figures.iter().enumerate().map(|(i, f)| {
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(S4))
                    .py(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(i + 1 < count, |d| {
                        d.border_r_1().border_color(rgb(palette.border))
                    })
                    .child(
                        div()
                            .small()
                            .semibold()
                            .text_color(rgb(palette.muted))
                            .child(f.label),
                    )
                    .child(
                        div()
                            .headline()
                            .tabular()
                            .text_color(rgb(palette.work_text))
                            .truncate()
                            .child(f.value.clone()),
                    )
                    .child(
                        div()
                            .small()
                            .truncate()
                            .text_color(rgb(tone(f.tone, palette)))
                            .child(f.note.clone()),
                    )
                    .child(
                        div()
                            .caption()
                            .mono()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(f.source),
                    )
            }))
    }

    fn space(screen: &Screen, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let bar = div()
            .mx(px(S4))
            .mb(px(S2))
            .h(px(20.))
            .flex()
            .gap(px(2.))
            .rounded(px(RADIUS))
            .overflow_hidden()
            .children(screen.schemas.iter().map(|s| {
                div()
                    .h_full()
                    .min_w(px(2.))
                    .w(relative(s.share))
                    .bg(rgb(series(s.color, palette)))
            }));
        let key = div()
            .px(px(S4))
            .pb(px(S3))
            .flex()
            .flex_wrap()
            .gap(px(S4))
            .small()
            .children(screen.schemas.iter().map(|s| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1 + 2.))
                    .child(
                        div()
                            .size(px(9.))
                            .rounded(px(2.))
                            .bg(rgb(series(s.color, palette))),
                    )
                    .child(div().mono().semibold().child(s.name.clone()))
                    .child(
                        div()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(s.note.clone()),
                    )
            }));
        let head = div()
            .h(px(CARD_HEAD))
            .px(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .bg(rgb(palette.tabs))
            .border_t_1()
            .border_color(rgb(palette.border))
            .small()
            .semibold()
            .text_color(rgb(palette.muted))
            .child(div().flex_1().child("Largest tables"))
            .child(div().w(px(80.)).flex().justify_end().child("Rows"))
            .child(div().w(px(130.)).flex().justify_end().child("Size"))
            .child(div().w(px(80.)).flex().justify_end().child("+ / day"));
        let rows = Self::largest_rows(screen, palette, cx);
        card(palette)
            .flex_1()
            .min_w_0()
            .child(card_head(
                "Where the space is",
                "pg_total_relation_size",
                palette,
            ))
            .child(div().pt(px(S3)).child(bar).child(key))
            .child(head)
            .children(rows)
            .when(screen.largest.iter().any(|t| t.locked), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .border_t_1()
                        .border_color(rgb(palette.border))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(
                            "~ A table being changed (locked) shows the catalog’s estimate: \
                             its exact size would wait for the change to finish.",
                        ),
                )
            })
    }

    /// The largest tables, a clickable row each.
    fn largest_rows<'a>(
        screen: &'a Screen,
        palette: &'a Palette,
        cx: &'a Context<Self>,
    ) -> impl Iterator<Item = impl IntoElement> + 'a {
        screen.largest.iter().enumerate().map(|(i, t)| {
            let (schema, name) = (Box::clone(&t.schema), Box::clone(&t.name));
            div()
                .id(("largest", i))
                .debug_selector(move || format!("largest-{i}"))
                .h(px(CARD_ROW))
                .px(px(S4))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.border))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette.hover)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    // The event's own copies: the view keeps its screen.
                    cx.emit(OverviewEvent::OpenTable {
                        schema: Box::clone(&schema),
                        name: Box::clone(&name),
                    });
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mono()
                        .truncate()
                        .child(t.shown.clone()),
                )
                .child(
                    div()
                        .w(px(80.))
                        .flex()
                        .justify_end()
                        .mono()
                        .tabular()
                        .child(t.rows.clone()),
                )
                .child(
                    div()
                        .w(px(130.))
                        .flex()
                        .justify_end()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            div()
                                .h(px(6.))
                                .w(px(2. + 68. * t.share))
                                .rounded_r(px(3.))
                                .bg(rgb(palette.chart[0])),
                        )
                        .child(div().mono().tabular().child(t.size.clone())),
                )
                .child(
                    div()
                        .w(px(80.))
                        .flex()
                        .justify_end()
                        .mono()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(t.per_day.clone()),
                )
        })
    }

    fn attention(screen: &Screen, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let lines = screen.signals.iter().enumerate().map(|(i, s)| {
            let open = s.open.clone();
            div()
                .id(("signal", i))
                .debug_selector(move || format!("signal-{i}"))
                .px(px(S4))
                .py(px(S2 + 1.))
                .flex()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.border))
                .when_some(open, |d, open| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(rgb(palette.hover)))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(open.clone())))
                })
                .child(
                    div()
                        .mt(px(5.))
                        .size(px(8.))
                        .flex_none()
                        .rounded_full()
                        .bg(rgb(level_color(s.level, palette))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().body().semibold().child(s.title.clone()))
                        .child(
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child(s.detail.clone()),
                        )
                        .child(
                            div()
                                .caption()
                                .mono()
                                .text_color(rgb(palette.muted))
                                .child(format!("source: {}", s.source)),
                        ),
                )
        });
        let warning: Hsla = rgb(palette.warning).into();
        card(palette)
            .flex_1()
            .min_w_0()
            .child(card_head(
                "Needs attention",
                "from the sources named on each row",
                palette,
            ))
            .when(screen.signals.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S4 + 2.))
                        .body()
                        .text_color(rgb(palette.ok))
                        .child("Nothing needs attention."),
                )
            })
            .children(lines)
            .when_some(screen.limited.as_ref(), |d, (user, grant)| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S2 + 2.))
                        .border_t_1()
                        .border_color(rgb(palette.border))
                        .bg(warning.opacity(0.1))
                        .small()
                        .text_color(rgb(palette.warning))
                        .child(format!(
                            "Signed in as {user} without pg_monitor: other roles’ sessions \
                             are hidden, so idle transactions and blocking can’t be checked. \
                             A DBA can run:"
                        ))
                        .child(div().pt(px(2.)).mono().child(grant.clone())),
                )
            })
    }

    fn changed(screen: &Screen, palette: &Palette) -> impl IntoElement {
        card(palette)
            .child(card_head(
                "What changed recently",
                "catalogs compared on this Mac",
                palette,
            ))
            .when(screen.changes.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S3))
                        .body()
                        .text_color(rgb(palette.muted))
                        .child(
                            "No structure changes seen yet. Each time Sequelizer reads the \
                             catalog it compares it with the one before.",
                        ),
                )
            })
            .children(screen.changes.iter().map(|(when, what)| {
                div()
                    .min_h(px(CARD_ROW))
                    .px(px(S4))
                    .py(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(when.clone()),
                    )
                    .child(div().flex_1().min_w_0().mono().child(what.clone()))
            }))
    }

    fn empty(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        card(palette)
            .p(px(S6 + 4.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(S3))
            .child(div().title().child("This database has no tables yet"))
            .child(div().body().text_color(rgb(palette.muted)).child(format!(
                "{} is empty. Start from a blank table, or paste a schema into a query tab \
                 and run it.",
                self.database
            )))
            .child(
                Button::new("overview-new-table", "New table…")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "overview-new-table".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(OverviewEvent::OpenSql(NEW_TABLE.to_owned()));
                    })),
            )
    }

    /// Reading or failed: said where the screen goes.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let failed = match &self.read {
            Read::Failed(reason) => Some(reason.clone()),
            Read::Reading { .. } | Read::Ready(_) => None,
        };
        div().px(px(S6)).child(
            card(palette)
                .p(px(S4))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(S3))
                .body()
                .map(|d| match failed {
                    None => d
                        .text_color(rgb(palette.muted))
                        .child("Reading the statistics…"),
                    Some(reason) => d
                        .child(div().semibold().child("Couldn’t read the overview"))
                        .child(
                            div()
                                .text_color(rgb(palette.muted))
                                .child(reason.to_string()),
                        )
                        .child(
                            Button::new("overview-retry", "Try again")
                                .kind(Kind::Secondary)
                                .render(palette)
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(OverviewEvent::Refresh)),
                                ),
                        ),
                }),
        )
    }
}

/// Drafted into a query tab for an empty database: the person edits and
/// runs it.
const NEW_TABLE: &str = "CREATE TABLE public.new_table (\n    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,\n    name text NOT NULL,\n    created_at timestamptz NOT NULL DEFAULT now()\n);\n";

impl Render for OverviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let screen = match &self.read {
            Read::Ready(ready) => Some(screen(ready, &self.server)),
            Read::Reading { .. } | Read::Failed(_) => None,
        };
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(
                screen.as_ref().map_or("", |s| s.subtitle.as_str()),
                palette,
                cx,
            ));
        let Some(screen) = screen else {
            return base.child(self.not_ready(palette, cx));
        };
        let body = div()
            .id("overview-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(S6))
            .pb(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4));
        if screen.empty {
            return base.child(body.child(self.empty(palette, cx)));
        }
        base.child(
            body.child(Self::figures(&screen, palette))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(S4))
                        .child(
                            div()
                                .flex_grow(1.)
                                .flex_basis(relative(0.56))
                                .min_w_0()
                                .child(Self::space(&screen, palette, cx)),
                        )
                        .child(
                            div()
                                .flex_grow(1.)
                                .flex_basis(relative(0.44))
                                .min_w_0()
                                .child(Self::attention(&screen, palette, cx)),
                        ),
                )
                .child(Self::changed(&screen, palette)),
        )
    }
}

/// A card's head: its title, and where its content comes from.
fn card_head(title: &'static str, note: &'static str, palette: &Palette) -> Div {
    div()
        .h(px(CARD_HEAD + 8.))
        .px(px(S4))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .child(div().body().semibold().child(title))
        .child(
            div()
                .caption()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(note),
        )
}

const fn tone(tone: Tone, palette: &Palette) -> u32 {
    match tone {
        Tone::Plain => palette.muted,
        Tone::Warning => palette.warning,
        Tone::Danger => palette.danger,
    }
}

fn series(index: usize, palette: &Palette) -> u32 {
    palette.chart.get(index).copied().unwrap_or(palette.accent)
}

const fn level_color(level: Level, palette: &Palette) -> u32 {
    match level {
        Level::Urgent => palette.danger,
        Level::Soon => palette.warning,
        Level::Tidy => palette.accent,
    }
}

// ---- What the screen says, worked out without drawing ----

/// What the screen shows, from what was read.
struct Screen {
    subtitle: String,
    empty: bool,
    figures: [Figure; 5],
    schemas: Vec<SchemaBar>,
    largest: Vec<Largest>,
    signals: Vec<Line>,
    /// Signed in without the right to see others' sessions: the login and
    /// the statement that would grant it.
    limited: Option<(String, String)>,
    changes: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Warning,
    Danger,
}

struct Figure {
    label: &'static str,
    value: String,
    note: String,
    source: &'static str,
    tone: Tone,
}

struct SchemaBar {
    name: SharedString,
    note: String,
    share: f32,
    /// Which of the palette's chart series.
    color: usize,
}

struct Largest {
    schema: Box<str>,
    name: Box<str>,
    /// Without `public.`.
    shown: String,
    rows: String,
    size: String,
    per_day: String,
    /// Of the largest's size, for its bar.
    share: f32,
    locked: bool,
}

struct Line {
    level: Level,
    title: String,
    detail: String,
    source: &'static str,
    open: Option<OverviewEvent>,
}

/// How many schemas the bar names; the rest are "other".
const SCHEMAS: usize = 5;
/// How many of the largest tables are listed.
const LARGEST: usize = 8;

fn screen(ready: &Ready, server: &str) -> Screen {
    let Ready {
        overview: o,
        growth,
        changes,
        at,
    } = ready;
    let tables = if o.tables == 0 {
        "no tables".to_owned()
    } else {
        format!(
            "{} in {}",
            units::count(o.tables, "table", "tables"),
            units::count(o.schemas, "schema", "schemas"),
        )
    };
    let subtitle = format!("{server} · {} · {tables}", units::bytes(o.bytes));
    let limited = o.sessions.idle_in_transaction.is_none();
    Screen {
        subtitle,
        empty: o.tables == 0,
        figures: figures(o, growth.as_ref()),
        schemas: schemas(o),
        largest: largest(o, growth.as_ref()),
        signals: o
            .attention(growth.as_ref().and_then(|g| g.xids_per_day), *at)
            .into_iter()
            .map(|(level, signal)| line(o, level, signal, *at))
            .collect(),
        limited: limited.then(|| {
            let user = quote(&o.user);
            (o.user.to_string(), format!("GRANT pg_monitor TO {user};"))
        }),
        changes: changes
            .iter()
            .map(|(when, what)| (units::ago(seconds(*at), seconds(*when)), what.to_string()))
            .collect(),
    }
}

fn figures(o: &Overview, growth: Option<&Growth>) -> [Figure; 5] {
    let size = Figure {
        label: "Size",
        value: units::bytes(o.bytes),
        note: growth.map_or_else(
            || "growth shows in an hour".to_owned(),
            |g| format!("{} a day", signed_bytes(g.bytes_per_day)),
        ),
        source: "pg_database_size",
        tone: Tone::Plain,
    };
    let busy = match &o.busy {
        Busy::Measured { busy, over, .. } => Figure {
            label: "Busy",
            value: format!("{busy:.1}"),
            note: format!("sessions at work on average, over {}", span(*over)),
            source: "pg_stat_statements",
            tone: Tone::Plain,
        },
        Busy::NotInstalled => Figure {
            label: "Busy",
            value: "—".to_owned(),
            note: "needs pg_stat_statements".to_owned(),
            source: "pg_extension",
            tone: Tone::Warning,
        },
        Busy::Unreadable(_) => Figure {
            label: "Busy",
            value: "—".to_owned(),
            note: "pg_stat_statements can’t be read".to_owned(),
            source: "pg_stat_statements",
            tone: Tone::Warning,
        },
    };
    let sessions = Figure {
        label: "Sessions",
        value: format!("{} / {}", o.sessions.total, o.sessions.max),
        note: match o.sessions.idle_in_transaction {
            Some(n) => format!("{n} idle in transaction"),
            None => "idle ones need pg_monitor".to_owned(),
        },
        source: "pg_stat_activity",
        tone: match o.sessions.idle_in_transaction {
            Some(0) => Tone::Plain,
            Some(_) => Tone::Danger,
            None => Tone::Warning,
        },
    };
    let cache = Figure {
        label: "Cache hit",
        value: o
            .cache
            .as_ref()
            .and_then(sequelizer_engine::overview::Cache::ratio)
            .map_or_else(|| "—".to_owned(), |r| format!("{:.1} %", r * 100.)),
        note: o.cache.as_ref().map_or_else(
            || "nothing read yet".to_owned(),
            |c| format!("shared buffers {}", c.buffers),
        ),
        source: "pg_stat_database",
        tone: Tone::Plain,
    };
    let (value, note, tone) = match &o.standby {
        Standby::Alone => ("—".to_owned(), "no replicas".to_owned(), Tone::Plain),
        Standby::Primary(replicas) => {
            let worst = replicas.iter().max_by_key(|r| r.lag);
            match worst {
                None => ("—".to_owned(), "no replicas".to_owned(), Tone::Plain),
                Some(r) => (
                    r.lag.map_or_else(|| "—".to_owned(), lag),
                    if replicas.len() == 1 {
                        format!("{}, {}", r.name, r.state)
                    } else {
                        format!("worst of {}: {}", replicas.len(), r.name)
                    },
                    Tone::Plain,
                ),
            }
        }
        Standby::Replaying(behind) => (
            behind.map_or_else(|| "—".to_owned(), lag),
            "this server is a standby".to_owned(),
            Tone::Plain,
        ),
    };
    let replicas = Figure {
        label: "Replica lag",
        value,
        note,
        source: "pg_stat_replication",
        tone,
    };
    [size, busy, sessions, cache, replicas]
}

fn schemas(o: &Overview) -> Vec<SchemaBar> {
    let total: u64 = o.by_schema.iter().map(|s| s.bytes).sum();
    let mut sorted: Vec<(&str, u64)> = o.by_schema.iter().map(|s| (&*s.name, s.bytes)).collect();
    sorted.sort_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
    let named = if sorted.len() > SCHEMAS {
        let rest: u64 = sorted.iter().skip(SCHEMAS - 1).map(|&(_, b)| b).sum();
        sorted.truncate(SCHEMAS - 1);
        sorted.push(("other", rest));
        sorted
    } else {
        sorted
    };
    named
        .iter()
        // The chart series, in turn.
        .zip((0..5).cycle())
        .map(|(&(name, bytes), color)| {
            let share = units::fraction(bytes, total);
            SchemaBar {
                name: SharedString::from(name.to_owned()),
                note: format!("{} · {}", units::bytes(bytes), units::percent(share)),
                share,
                color,
            }
        })
        .collect()
}

fn largest(o: &Overview, growth: Option<&Growth>) -> Vec<Largest> {
    let most = o.largest.iter().map(|t| t.bytes).max().unwrap_or(0);
    o.largest
        .iter()
        .take(LARGEST)
        .map(|t| {
            let per_day = growth
                .and_then(|g| {
                    g.inserted_per_day
                        .iter()
                        .find(|(s, n, _)| *s == t.schema && *n == t.name)
                })
                .map_or_else(
                    || "—".to_owned(),
                    |&(_, _, rate)| format!("+{}", units::compact(whole(rate))),
                );
            Largest {
                schema: Box::clone(&t.schema),
                name: Box::clone(&t.name),
                shown: if &*t.schema == "public" {
                    t.name.to_string()
                } else {
                    format!("{}.{}", t.schema, t.name)
                },
                rows: t.rows.map_or_else(|| "—".to_owned(), units::approx_rows),
                size: if t.locked {
                    format!("~{}", units::bytes(t.bytes))
                } else {
                    units::bytes(t.bytes)
                },
                per_day,
                share: units::fraction(t.bytes, most),
                locked: t.locked,
            }
        })
        .collect()
}

fn line(o: &Overview, level: Level, signal: Signal, now: SystemTime) -> Line {
    match signal {
        Signal::Blocking(index) => blocking(o, level, index),
        Signal::Wraparound { days_left } => wraparound(o, level, days_left),
        Signal::HeavyStatement => heavy(o, level),
        Signal::DeadRows(index) => dead_rows(o, level, index),
        Signal::UnusedIndexes => unused(o, level, now),
        Signal::ReplicaLag(index) => replica_lag(o, level, index),
    }
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{schema}.{name}")
}

fn open_table(schema: &str, name: &str) -> OverviewEvent {
    OverviewEvent::OpenTable {
        schema: schema.into(),
        name: name.into(),
    }
}

fn blocking(o: &Overview, level: Level, index: usize) -> Line {
    let b = o.blocking.as_ref().and_then(|b| b.get(index));
    let who = b.map_or("A session", |b| {
        if b.application.is_empty() {
            "A session"
        } else {
            &b.application
        }
    });
    Line {
        level,
        title: format!(
            "{who} is holding up {}",
            units::count(b.map_or(0, |b| b.waiting), "session", "sessions")
        ),
        detail: b.map_or_else(String::new, |b| {
            format!(
                "pid {} has been {}{}; the others wait on its locks.",
                b.pid,
                b.state,
                b.for_
                    .map_or_else(String::new, |d| format!(" for {}", span(d)))
            )
        }),
        source: "pg_stat_activity · pg_locks",
        open: Some(OverviewEvent::OpenSessions),
    }
}

fn wraparound(o: &Overview, level: Level, days_left: Option<f64>) -> Line {
    let x = o.oldest_xid.as_ref();
    let (schema, table) = x.map_or(("", ""), |x| (&*x.schema, &*x.table));
    Line {
        level,
        title: format!(
            "{} is {} of the way to wraparound",
            qualified(schema, table),
            share(x.map_or(0., sequelizer_engine::overview::XidAge::share))
        ),
        detail: format!(
            "Transaction ID age {}{}",
            units::grouped(x.map_or(0, |x| x.age)),
            days_left.map_or_else(
                || ": autovacuum’s freezing has fallen behind.".to_owned(),
                |d| format!(": about {} days left at the recent rate.", whole(d)),
            )
        ),
        source: "pg_class.relfrozenxid",
        open: Some(open_table(schema, table)),
    }
}

fn heavy(o: &Overview, level: Level) -> Line {
    let top = match &o.busy {
        Busy::Measured { top, .. } => top.as_ref(),
        Busy::NotInstalled | Busy::Unreadable(_) => None,
    };
    Line {
        level,
        title: format!(
            "One statement takes {} of database time",
            share(top.map_or(0., |t| t.share))
        ),
        detail: top.map_or_else(String::new, |t| {
            format!(
                "{} at {} each{}",
                units::count(t.calls, "call", "calls"),
                units::duration(Duration::from_secs_f64(t.mean_ms.max(0.) / 1000.)),
                if t.text.is_some() {
                    ". Click to open it."
                } else {
                    "."
                }
            )
        }),
        source: "pg_stat_statements",
        open: top
            .and_then(|t| t.text.as_deref())
            .map(|text| OverviewEvent::OpenSql(text.to_owned())),
    }
}

fn dead_rows(o: &Overview, level: Level, index: usize) -> Line {
    let d = o.dead.get(index);
    let (schema, table) = d.map_or(("", ""), |d| (&*d.schema, &*d.table));
    Line {
        level,
        title: format!(
            "{} is {} dead rows",
            qualified(schema, table),
            share(d.map_or(0., sequelizer_engine::overview::DeadRows::share))
        ),
        detail: d.map_or_else(String::new, |d| {
            format!(
                "{} dead to {} live: autovacuum hasn’t caught up.",
                units::grouped(d.dead),
                units::grouped(d.live)
            )
        }),
        source: "pg_stat_user_tables",
        open: Some(open_table(schema, table)),
    }
}

fn unused(o: &Overview, level: Level, now: SystemTime) -> Line {
    let since = o
        .stats_since
        .and_then(|s| now.duration_since(s).ok())
        .map_or_else(String::new, |d| format!(" in {}", span(d)));
    let names: Vec<&str> = o.unused.largest.iter().map(|i| &*i.name).collect();
    Line {
        level,
        title: format!(
            "{} never used{since}",
            units::count(o.unused.count, "index", "indexes")
        ),
        detail: format!(
            "{} on disk; every write still maintains them. Largest: {}.",
            units::bytes(o.unused.bytes),
            names.join(", ")
        ),
        source: "pg_stat_user_indexes",
        open: None,
    }
}

fn replica_lag(o: &Overview, level: Level, index: Option<usize>) -> Line {
    let (title, source) = match (index, &o.standby) {
        (Some(i), Standby::Primary(replicas)) => {
            let r = replicas.get(i);
            (
                format!(
                    "Replica {} is {} behind",
                    r.map_or("", |r| &*r.name),
                    r.and_then(|r| r.lag).map_or_else(|| "far".to_owned(), lag)
                ),
                "pg_stat_replication",
            )
        }
        (_, Standby::Replaying(behind)) => (
            format!(
                "This standby is {} behind its primary",
                behind.map_or_else(|| "far".to_owned(), lag)
            ),
            "pg_last_xact_replay_timestamp",
        ),
        _ => ("A replica is behind".to_owned(), "pg_stat_replication"),
    };
    Line {
        level,
        title,
        detail: "Reads from it see older data.".to_owned(),
        source,
        open: None,
    }
}

/// A login as SQL writes it: quoted only when it must be.
fn quote(name: &str) -> String {
    let plain = name
        .chars()
        .enumerate()
        .all(|(i, c)| c == '_' || c.is_ascii_lowercase() || (i > 0 && c.is_ascii_digit()));
    if plain && !name.is_empty() {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// A share, 0 to 1, as a percentage.
fn share(share: f64) -> String {
    let p = share * 100.;
    if p < 10. {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// A rate as a whole count: negative and not-a-number as 0.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0 and rounded; a saturating cast is the point"
)]
fn whole(rate: f64) -> u64 {
    if rate.is_finite() {
        rate.max(0.).round() as u64
    } else {
        0
    }
}

/// Growth in bytes, with its sign.
fn signed_bytes(per_day: f64) -> String {
    if per_day < 0. {
        format!("−{}", units::bytes(whole(-per_day)))
    } else {
        format!("+{}", units::bytes(whole(per_day)))
    }
}

/// A replica's lag: "0.2 s", "4 min".
fn lag(behind: Duration) -> String {
    if behind < Duration::from_mins(1) {
        format!("{:.1} s", behind.as_secs_f64())
    } else {
        span(behind)
    }
}

/// A long span the way people say it: "6 min", "5 h", "41 days".
fn span(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3_600 => format!("{} min", s / 60),
        3_600..172_800 => format!("{} h", s / 3_600),
        _ => format!("{} days", s / 86_400),
    }
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::overview::{
        Blocker, Cache, DeadRows, Replica, SchemaSize, Sessions, TableSize, UnusedIndexes, XidAge,
    };

    use super::*;

    fn overview() -> Overview {
        let table = |schema: &str, name: &str, bytes: u64| TableSize {
            schema: schema.into(),
            name: name.into(),
            rows: Some(bytes / 100),
            bytes,
            inserted: Some(1_000),
            locked: false,
        };
        Overview {
            database: "orders".into(),
            user: "srini_ro".into(),
            bytes: 50_000_000_000,
            tables: 64,
            schemas: 3,
            by_schema: vec![
                SchemaSize {
                    name: "public".into(),
                    bytes: 30_000_000_000,
                },
                SchemaSize {
                    name: "audit".into(),
                    bytes: 20_000_000_000,
                },
            ],
            largest: vec![
                table("audit", "events", 20_000_000_000),
                table("public", "orders", 10_000_000_000),
            ],
            cache: Some(Cache {
                hits: 987,
                reads: 13,
                buffers: "8GB".into(),
            }),
            sessions: Sessions {
                total: 41,
                max: 200,
                idle_in_transaction: Some(2),
            },
            standby: Standby::Primary(vec![Replica {
                name: "prod-orders-ro".into(),
                state: "streaming".into(),
                lag: Some(Duration::from_millis(200)),
            }]),
            busy: Busy::NotInstalled,
            blocking: Some(vec![Blocker {
                pid: 4121,
                application: "admin-dashboard".into(),
                state: "idle in transaction".into(),
                for_: Some(Duration::from_secs(372)),
                waiting: 3,
            }]),
            oldest_xid: Some(XidAge {
                schema: "audit".into(),
                table: "events".into(),
                age: 1_410_233_901,
                freeze_max_age: 200_000_000,
            }),
            dead: vec![DeadRows {
                schema: "public".into(),
                table: "order_events".into(),
                dead: 60_000,
                live: 100_000,
            }],
            unused: UnusedIndexes::default(),
            stats_since: None,
            next_xid: Some(5_000_000_000),
        }
    }

    fn ready(o: Overview, growth: Option<Growth>) -> Ready {
        Ready {
            overview: o,
            growth,
            changes: Vec::new(),
            at: SystemTime::now(),
        }
    }

    #[test]
    fn the_figures_say_what_was_read_and_where_from() {
        let s = screen(&ready(overview(), None), "PostgreSQL 16.4");
        assert_eq!(
            s.subtitle,
            "PostgreSQL 16.4 · 46.6 GB · 64 tables in 3 schemas"
        );
        let [size, busy, sessions, cache, replicas] = &s.figures;
        assert_eq!(size.note, "growth shows in an hour");
        assert_eq!((busy.value.as_str(), busy.tone), ("—", Tone::Warning));
        assert_eq!(sessions.value, "41 / 200");
        assert_eq!(
            (sessions.note.as_str(), sessions.tone),
            ("2 idle in transaction", Tone::Danger)
        );
        assert_eq!(cache.value, "98.7 %");
        assert_eq!(replicas.value, "0.2 s");
        assert_eq!(replicas.note, "prod-orders-ro, streaming");
        assert_eq!(s.limited, None);
        assert!(!s.empty);
    }

    #[test]
    fn attention_is_worded_most_urgent_first_and_opens_what_it_names() {
        let s = screen(&ready(overview(), None), "PostgreSQL 16.4");
        let titles: Vec<&str> = s.signals.iter().map(|l| l.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "admin-dashboard is holding up 3 sessions",
                "audit.events is 71 % of the way to wraparound",
                "public.order_events is 38 % dead rows",
            ]
        );
        assert_eq!(
            s.signals[0].detail,
            "pid 4121 has been idle in transaction for 6 min; the others wait on its locks."
        );
        assert_eq!(
            s.signals[0].open,
            Some(OverviewEvent::OpenSessions),
            "ending a session is an Admin action: the line opens Admin, never ends it here"
        );
        assert_eq!(
            s.signals[2].open,
            Some(OverviewEvent::OpenTable {
                schema: "public".into(),
                name: "order_events".into()
            })
        );
    }

    #[test]
    fn a_login_without_pg_monitor_is_told_what_it_cannot_see() {
        let mut o = overview();
        o.sessions.idle_in_transaction = None;
        o.blocking = None;
        o.user = "Read Only".into();
        let s = screen(&ready(o, None), "PostgreSQL 16.4");
        assert_eq!(
            s.limited,
            Some((
                "Read Only".to_owned(),
                "GRANT pg_monitor TO \"Read Only\";".to_owned()
            ))
        );
        assert_eq!(s.figures[2].note, "idle ones need pg_monitor");
        assert!(s.signals.iter().all(|l| !l.title.contains("holding up")));
    }

    #[test]
    fn growth_shows_a_day_and_per_table() {
        let growth = Growth {
            over: Duration::from_hours(48),
            bytes_per_day: 1_610_612_736.,
            xids_per_day: Some(38_000_000.),
            inserted_per_day: vec![("public".into(), "orders".into(), 213_700.)],
        };
        let s = screen(&ready(overview(), Some(growth)), "PostgreSQL 16.4");
        assert_eq!(s.figures[0].note, "+1.5 GB a day");
        assert_eq!(s.largest[0].shown, "audit.events");
        assert_eq!(s.largest[0].per_day, "—");
        assert_eq!(s.largest[1].shown, "orders");
        assert_eq!(s.largest[1].per_day, "+214 k");
        // With a rate, wraparound says how long is left.
        assert!(
            s.signals[1]
                .detail
                .ends_with("about 16 days left at the recent rate."),
            "{}",
            s.signals[1].detail
        );
    }

    #[test]
    fn space_names_the_largest_schemas_and_the_rest_as_other() {
        let mut o = overview();
        o.by_schema = (0..7)
            .map(|i| SchemaSize {
                name: format!("s{i}").into(),
                bytes: 100 * (i + 1),
            })
            .collect();
        let s = screen(&ready(o, None), "");
        let names: Vec<&str> = s.schemas.iter().map(|b| b.name.as_ref()).collect();
        assert_eq!(names, ["s6", "s5", "s4", "s3", "other"]);
        assert_eq!(s.schemas[4].note, "600 B · 21 %");
    }

    #[test]
    fn an_empty_database_says_so() {
        let mut o = overview();
        o.tables = 0;
        let s = screen(&ready(o, None), "PostgreSQL 17.2");
        assert!(s.empty);
        assert_eq!(s.subtitle, "PostgreSQL 17.2 · 46.6 GB · no tables");
    }

    #[gpui::test]
    fn a_largest_table_or_a_signal_opens_what_it_names(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, prelude::*};

        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = OverviewView::new(
                Opened {
                    label: "dev".into(),
                    server: "PostgreSQL 16.4".to_owned(),
                    appearance: Appearance::default(),
                },
                cx,
            );
            view.read = Read::Ready(Box::new(ready(overview(), None)));
            view
        });
        let events = cx.new(|_| Vec::new());
        cx.update(|_, cx| {
            // The handle the subscription keeps, to note each event.
            let noted = events.clone();
            cx.subscribe(&view, move |_, event: &OverviewEvent, cx| {
                noted.update(cx, |events, _| events.push(event.clone()));
            })
            .detach();
        });
        cx.run_until_parked();
        for selector in ["largest-1", "signal-0", "signal-2"] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} isn't on screen"));
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        }
        let table = |schema: &str, name: &str| OverviewEvent::OpenTable {
            schema: schema.into(),
            name: name.into(),
        };
        // The blocking session (signal 0) opens Admin's Sessions.
        assert_eq!(
            events.read_with(cx, |e, _| e.clone()),
            [
                table("public", "orders"),
                OverviewEvent::OpenSessions,
                table("public", "order_events")
            ]
        );
    }
}
