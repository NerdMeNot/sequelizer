//! "Why did it change?": a figure held against the stretch of time
//! before it, told apart every way its rows can be, and which way says
//! the most. Worked out from the figure's own SQL (`sequelizer-sql`'s
//! `why`) and by arithmetic (`sequelizer-engine`'s), with no model asked.
//! One view, under the answer it is about: a question's or a
//! conversation's. It says where a change is, never what caused it.

use std::fmt::Write as _;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, WeakEntity, Window, div, prelude::*, px, relative, rgb,
};
use sequelizer_context::ask::Day;
use sequelizer_engine::filter::Test;
use sequelizer_engine::question::{Col, Holds, Only};
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_engine::why::{Adds, Part, Point, Read as Row, Split, Why};
use sequelizer_sql::why::{Against, MOST};

use super::questions::reader::Reader;
use super::questions::sheet::Extra;
use crate::assets::Icon;
use crate::charts::events;
use crate::motion::soon;
use crate::theme::size::{CONTROL_SMALL, HAIR, RADIUS, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon_button, segmented, tip};
use crate::units::figure;

/// The ways offered, and the values shown of one: those with the change,
/// then those against it.
const WAYS: usize = 5;
const WITH: usize = 6;
const THOSE_AGAINST: usize = 3;
/// The most lines a model is told of one way.
const TOLD: usize = 6;

/// One thing the figure can be held against, and the read that does it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Other {
    pub against: Against,
    /// "August 2013".
    pub said: String,
    pub sql: String,
    /// How many days each has, where that is known.
    pub days: Option<(i64, i64)>,
    /// How many stretches it is: more than one, and it is held against
    /// their average.
    pub many: i32,
}

impl Other {
    /// On the switch between them.
    fn tab(&self) -> SharedString {
        if self.against == Against::Usual {
            "The usual".into()
        } else {
            self.said.clone().into() // drawn text owns its string
        }
    }
}

/// The column a filter goes on: its table's handle, its name and type.
type OnColumn = (Box<str>, Box<str>, Box<str>);

/// A change to be looked into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WhyAsked {
    /// The stretch it is about, and whatever else the figure is of.
    pub title: String,
    /// What the figure counts: "flights".
    pub measure: String,
    /// It adds up: a sum or a count.
    pub sums: bool,
    /// It isn't over: as many days of the other are read.
    pub so_far: bool,
    /// Its first and last day, where it is a stretch of time.
    pub within: Option<(Day, Day)>,
    pub others: Vec<Other>,
    /// The ways asked for: what each is called, and the column a filter
    /// for one of its values goes on.
    pub ways: Vec<(Box<str>, Option<OnColumn>)>,
}

pub(super) enum WhyEvent {
    /// Closed by the person.
    Close,
    /// Only the rows with this value.
    Pick(Box<Extra>),
    /// What was read, and how it went: for the log.
    Read(Box<str>, String),
}

pub(super) struct WhyView {
    reader: WeakEntity<Reader>,
    asked: WhyAsked,
    other: usize,
    /// The place of the way shown among those told apart.
    way: usize,
    why: Option<Rc<Why>>,
    failed: Option<SharedString>,
    reading: Option<Task<()>>,
}

impl EventEmitter<WhyEvent> for WhyView {}

fn number(cell: Option<&str>) -> Option<f64> {
    cell?.trim().parse().ok()
}

/// The rows as they were read, for the arithmetic: `cell` gives a row's
/// value at a column, and what is held against is `many` stretches.
fn rows_of<'c>(
    rows: usize,
    (many, sums): (i32, bool),
    cell: impl Fn(usize, usize) -> Option<&'c str>,
) -> Vec<Row> {
    let own = |text: Option<&str>| text.map(Box::from);
    (0..rows)
        .filter_map(|row| {
            let point = |at: usize| Point {
                figure: number(cell(row, at)),
                weight: number(cell(row, at + 1)).unwrap_or(0.),
            };
            // An average is one of all their rows already.
            let many = f64::from(many);
            let before = point(5);
            let before = Point {
                figure: before.figure.map(|v| if sums { v / many } else { v }),
                weight: before.weight / many,
            };
            Some(Row {
                way: cell(row, 0)?.parse().ok()?,
                value: own(cell(row, 1)),
                called: own(cell(row, 2)),
                now: point(3),
                before,
                many: cell(row, 7)?.parse().ok()?,
            })
        })
        .collect()
}

impl WhyAsked {
    /// What the AI's session read, looked into.
    pub(super) fn of_rows(&self, rows: &[Box<[Option<Box<str>>]>]) -> Option<Why> {
        let cell = |row: usize, at: usize| rows.get(row)?.get(at)?.as_deref();
        let many = self.others.first()?.many;
        Why::of(rows_of(rows.len(), (many, self.sums), cell), self.sums)
    }

    /// Held against the usual first, where that is known: what is far from
    /// the rest isn't told by the one before it.
    pub(super) fn against_usual(mut self) -> Self {
        let usual = |other: &Other| other.against == Against::Usual;
        if let Some(at) = self.others.iter().position(usual) {
            self.others.swap(0, at);
        }
        self
    }

    fn of_page(&self, page: &Page, other: usize) -> Option<Why> {
        let cell = |row: usize, at: usize| match page.cell(row, at)? {
            sequelizer_engine::result::Cell::Text { text, .. } => Some(text),
            sequelizer_engine::result::Cell::Null => None,
        };
        let many = self.others.get(other)?.many;
        Why::of(rows_of(page.rows(), (many, self.sums), cell), self.sums)
    }

    fn way_said(&self, split: &Split) -> &str {
        self.ways.get(split.way).map_or("", |(said, _)| said)
    }

    /// "September 2013: 27,574 flights, down 1,753 (6.0%) from August
    /// 2013."
    fn change(&self, why: &Why, other: &Other) -> String {
        let measure = if self.measure.is_empty() {
            String::new()
        } else {
            format!(" {}", self.measure)
        };
        let title = &self.title;
        let against = &other.said;
        let (Some(now), Some(before)) = (why.now, why.before) else {
            return match (why.now, why.before) {
                (Some(now), None) => {
                    format!("{title}: {}{measure}. {against} had none.", figure(now))
                }
                (None, Some(before)) => {
                    format!("{title} had none. {against}: {}{measure}.", figure(before))
                }
                _ => format!("Neither {title} nor {against} has any."),
            };
        };
        let change = now - before;
        if change == 0. {
            return format!("{title}: {}{measure}, the same as {against}.", figure(now));
        }
        // Past a tripling, a percentage is no size anyone sees.
        if before > 0. && now >= before * 3. {
            return format!(
                "{title}: {}{measure}, {:.1} times {against}, which had {}.",
                figure(now),
                now / before,
                figure(before)
            );
        }
        let way = if change > 0. { "up" } else { "down" };
        let percent = why
            .percent()
            .map_or_else(String::new, |by| format!(" ({:.1}%)", by.abs()));
        format!(
            "{title}: {}{measure}, {way} {}{percent} from {against}.",
            figure(now),
            figure(change.abs())
        )
    }

    /// Where most of it is, in a sentence or two.
    fn lead(&self, why: &Why, other: &Other) -> String {
        let mut said = String::new();
        if self.so_far {
            let days = other.days.map_or(0, |(now, _)| now);
            let s = if days == 1 { "" } else { "s" };
            // Writing to a String can't fail.
            write!(
                said,
                "It isn\u{2019}t over, so only the first {days} day{s} of each are held together. "
            )
            .ok();
        }
        if let Some((now, before)) = other.days
            && self.sums
            && now != before
            && let (Some(n), Some(b)) = (why.now, why.before)
            && let (Some(n), Some(b)) = (each_day(n, now), each_day(b, before))
            && b != 0.
        {
            let by = (n - b) / b.abs() * 100.;
            write!(
                said,
                "It has {now} days and {} {before}: a day, it is {}. ",
                other.said,
                percent_said(by)
            )
            .ok();
        }
        let Some(first) = why.splits.first() else {
            said.push_str("There is nothing here to tell its rows apart by.");
            return said;
        };
        let Some(change) = why.change().filter(|change| *change != 0.) else {
            return said;
        };
        if why.adds == Adds::No {
            write!(
                said,
                "This figure isn\u{2019}t the sum of its parts, so each {} is held against itself.",
                self.way_said(first)
            )
            .ok();
            return said;
        }
        if why.is_alike() {
            said.push_str("It changed much alike everywhere: no one part made it.");
            return said;
        }
        if let Some(part) = first.parts.first().filter(|part| part.made * change > 0.) {
            let share = part.made / change;
            let name = part.said().unwrap_or("rows without one");
            let most = if share >= 1. {
                format!("All of it and more is {name}")
            } else if share >= 0.5 {
                format!("Most of it is {name}")
            } else {
                format!("The largest part of it is {name}")
            };
            write!(
                said,
                "{most} ({}), by {}.",
                signed(part.made),
                self.way_said(first)
            )
            .ok();
        }
        said
    }

    /// What a model is told of it, to answer from.
    pub(super) fn told(&self, why: &Why) -> String {
        let Some(other) = self.others.first() else {
            return String::new();
        };
        let mut said = format!("{} {}", self.change(why, other), self.lead(why, other));
        for split in why.splits.iter().take(3) {
            write!(said, "\nBy {}:", self.way_said(split)).ok();
            for part in split.parts.iter().take(TOLD) {
                let name = part.said().unwrap_or("(none)");
                let was = |value: Option<f64>| value.map_or_else(|| "none".to_owned(), figure);
                write!(
                    said,
                    " {name} {} to {} ({});",
                    was(part.before),
                    was(part.now),
                    signed(part.made)
                )
                .ok();
            }
        }
        said
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a number of days, far below 2^52"
)]
fn each_day(figure: f64, days: i64) -> Option<f64> {
    (days > 0).then(|| figure / days as f64)
}

fn percent_said(by: f64) -> String {
    let way = if by < 0. { "down" } else { "up" };
    format!("{way} {:.1}%", by.abs())
}

/// "+1,204", "−36.5".
fn signed(value: f64) -> String {
    let sign = if value < 0. { "\u{2212}" } else { "+" };
    let size = value.abs();
    // Past a hundred, hundredths say nothing.
    let size = if size >= 100. { size.round() } else { size };
    format!("{sign}{}", figure(size))
}

/// Those of `parts` shown: with the change, then against it; and how many
/// are left.
fn shown(parts: &[Part], change: f64, adds: Adds) -> (Vec<&Part>, Vec<&Part>) {
    let moved = |part: &&Part| part.made != 0.;
    if adds == Adds::No {
        let mut parts = parts.iter().filter(moved);
        let first = parts.by_ref().take(WITH + THOSE_AGAINST).collect();
        return (first, parts.collect());
    }
    let (with, mut against): (Vec<&Part>, Vec<&Part>) = parts
        .iter()
        .filter(moved)
        .partition(|part| part.made * change > 0.);
    // The largest against it first.
    against.reverse();
    let mut left: Vec<&Part> = with.iter().skip(WITH).copied().collect();
    left.extend(against.iter().skip(THOSE_AGAINST));
    let shown = with
        .into_iter()
        .take(WITH)
        .chain(against.into_iter().take(THOSE_AGAINST));
    (shown.collect(), left)
}

impl WhyView {
    pub(super) fn new(reader: WeakEntity<Reader>, asked: WhyAsked, cx: &mut Context<Self>) -> Self {
        let mut view = Self::with(reader, asked, None);
        view.read(cx);
        view
    }

    /// One already read, by the AI's session.
    pub(super) fn with(reader: WeakEntity<Reader>, asked: WhyAsked, why: Option<Why>) -> Self {
        Self {
            reader,
            asked,
            other: 0,
            way: 0,
            why: why.map(Rc::new),
            failed: None,
            reading: None,
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(other) = self.asked.others.get(self.other) else {
            return;
        };
        let sql: Box<str> = other.sql.as_str().into(); // the read outlives this look
        let reader = WeakEntity::clone(&self.reader);
        self.reading = Some(cx.spawn(async move |view, cx| {
            let read: Result<(Box<[ResultColumn]>, Page), _> =
                Reader::read(&reader, &sql, MOST, cx).await;
            view.update(cx, |view, cx| view.came(sql, read, cx))
                // Closed meanwhile.
                .ok();
        }));
        cx.notify();
    }

    fn came(
        &mut self,
        sql: Box<str>,
        read: Result<(Box<[ResultColumn]>, Page), SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.reading = None;
        let outcome = match read {
            Ok((_, page)) => {
                self.why = self.asked.of_page(&page, self.other).map(Rc::new);
                self.failed = self.why.is_none().then(|| "Nothing came back.".into());
                self.way = 0;
                format!("ok, {} rows, why it changed", page.rows())
            }
            Err(why) => {
                self.failed = Some(why.clone()); // a cheap shared string
                format!("failed: {why}")
            }
        };
        cx.emit(WhyEvent::Read(sql, outcome));
        cx.notify();
    }

    /// What it found, once read.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn found(&self) -> Option<(String, &Why)> {
        let (why, other) = (self.why.as_ref()?, self.asked.others.get(self.other)?);
        let said = format!(
            "{} {}",
            self.asked.change(why, other),
            self.asked.lead(why, other)
        );
        Some((said, why))
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn failure(&self) -> Option<&SharedString> {
        self.failed.as_ref()
    }

    /// A filter for one value of the way shown.
    fn only(&self, split: &Split, part: &Part) -> Option<Extra> {
        let (handle, name, type_name) = self.asked.ways.get(split.way)?.1.clone()?; // the filter's own
        let test = part.value.clone().map_or(Test::IsNull, Test::Equals);
        Some(Extra {
            handle,
            through: None,
            only: Only {
                col: Col {
                    table: 0,
                    name,
                    type_name,
                },
                holds: Holds::Fixed(test),
            },
        })
    }

    // ---- Drawing ----

    fn head(&self, words: String, palette: &Palette, cx: &Context<Self>) -> Div {
        let others = self.asked.others.iter().enumerate();
        let choices = others.map(|(at, other)| (at, other.tab(), None));
        div()
            .flex()
            .items_start()
            .gap(px(S2))
            .child(div().flex_1().min_w_0().medium().child(words))
            .when(self.asked.others.len() > 1, |d| {
                d.child(segmented(
                    palette,
                    "why-against",
                    choices,
                    self.other,
                    cx,
                    |view: &mut Self, at, _, cx| {
                        view.other = at;
                        view.read(cx);
                    },
                ))
            })
            .child(
                icon_button("why-close", Icon::Close, palette.muted, palette)
                    .debug_selector(|| "why-close".to_owned())
                    .tooltip(tip("Close", None))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WhyEvent::Close))),
            )
    }

    fn row(
        &self,
        (at, split, part): (usize, &Split, &Part),
        (most, weighed): (f64, bool),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = part.said().map_or_else(|| "None".to_owned(), str::to_owned);
        let was = |value: Option<f64>| value.map_or_else(|| "none".to_owned(), figure);
        let from = format!("{} \u{2192} {}", was(part.before), was(part.now));
        // Mostly that there is more of it, or less, not that it changed.
        let mix = weighed && part.mix * part.made > 0. && part.mix.abs() > part.made.abs() / 2.;
        let mixed = mix.then_some("mostly how many");
        let only = self.only(split, part);
        let hover = palette.hover;
        let pressed = only.is_some();
        let row = div()
            .id(("why-part", at))
            .debug_selector(move || format!("why-part-{at}"))
            .h(px(CONTROL_SMALL + S1))
            .px(px(S1))
            .rounded(px(RADIUS))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .w(relative(0.28))
                    .flex()
                    .gap(px(S2))
                    .child(div().min_w_0().truncate().child(name))
                    .children(mixed.map(|said| {
                        div()
                            .flex_none()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(said)
                    })),
            )
            .child(bar(part.made / most, palette))
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .text_right()
                    .tabular()
                    .child(signed(part.made)),
            )
            .child(
                div()
                    .w(relative(0.24))
                    .flex_none()
                    .text_right()
                    .truncate()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(from),
            )
            .when(pressed, |d| {
                d.cursor_pointer().hover(move |s| s.bg(rgb(hover)))
            });
        match only {
            Some(only) => row
                .tooltip(tip("Only these rows", None))
                .on_click(cx.listener(move |_, _, _, cx| {
                    // Each press takes its own copy.
                    cx.emit(WhyEvent::Pick(Box::new(only.clone())));
                }))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    fn split(&self, why: &Why, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let split = why.splits.get(self.way)?;
        let change = why.change().unwrap_or(0.);
        let (rows, left) = shown(&split.parts, change, why.adds);
        let made: f64 = left.iter().map(|part| part.made).sum();
        let rest = split.rest.map_or(made, |rest| rest + made);
        let most = rows
            .iter()
            .map(|part| part.made.abs())
            .chain(std::iter::once(if why.adds == Adds::No {
                0.
            } else {
                rest.abs()
            }))
            .fold(0., f64::max)
            .max(f64::MIN_POSITIVE);
        let ways = why.splits.iter().take(WAYS).enumerate();
        let ways = ways.map(|(at, split)| {
            let shown = at == self.way;
            Button::new(
                ("why-way", at),
                format!("By {}", self.asked.way_said(split)),
            )
            .kind(if shown { Kind::Secondary } else { Kind::Quiet })
            .small()
            .render(palette)
            .debug_selector(move || format!("why-way-{at}"))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.way = at;
                cx.notify();
            }))
        });
        let weighed = why.adds == Adds::Weighed;
        let others = (why.adds != Adds::No && rest.abs() > most * 0.005).then(|| {
            div()
                .h(px(CONTROL_SMALL + S1))
                .px(px(S1))
                .flex()
                .items_center()
                .gap(px(S3))
                .text_color(rgb(palette.muted))
                .child(div().w(relative(0.28)).child("All the others"))
                .child(bar(rest / most, palette))
                .child(
                    div()
                        .w(px(76.))
                        .flex_none()
                        .text_right()
                        .tabular()
                        .child(signed(rest)),
                )
                .child(div().w(relative(0.24)).flex_none())
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(div().flex().flex_wrap().gap(px(S1)).children(ways))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .children(rows.into_iter().enumerate().map(|(at, part)| {
                            self.row((at, split, part), (most, weighed), palette, cx)
                        }))
                        .children(others),
                ),
        )
    }
}

/// How much one part made, from the middle: to the left a fall, to the
/// right a rise. Neither is good or bad by itself, so neither is red.
fn bar(share: f64, palette: &Palette) -> Div {
    #[expect(clippy::cast_possible_truncation, reason = "a share, from -1 to 1")]
    let share = share as f32;
    let half = |fills: bool| {
        div()
            .flex_1()
            .h(px(S3))
            .flex()
            .when(share < 0., Styled::justify_end)
            .when(fills, |d| {
                d.child(
                    div()
                        .h_full()
                        .w(relative(share.abs().clamp(0.01, 1.)))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(if share < 0. {
                            palette.chart[1]
                        } else {
                            palette.chart[0]
                        })),
                )
            })
    };
    div()
        .flex_1()
        .min_w(px(80.))
        .flex()
        .items_center()
        .child(half(share < 0.))
        .child(div().w(px(1.)).h(px(S4 + HAIR)).bg(rgb(palette.border)))
        .child(half(share > 0.))
}

impl Render for WhyView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let other = self.asked.others.get(self.other);
        let read = self.why.as_ref().zip(other);
        let title = &self.asked.title;
        let words = match &read {
            Some((why, other)) if self.reading.is_none() => self.asked.change(why, other),
            _ => format!("Why {title} changed"),
        };
        let lead = read
            .as_ref()
            .filter(|_| self.reading.is_none())
            .map(|(why, other)| self.asked.lead(why, other))
            .filter(|lead| !lead.is_empty());
        let within = self.asked.within;
        let marked = within.and_then(|(from, last)| {
            let events = events::of(window.window_handle().window_id(), cx);
            let then = events.iter().filter(|e| e.from <= last && e.last >= from);
            let then: Vec<String> = then
                .map(|e| format!("{} ({})", e.words, e.when()))
                .collect();
            (!then.is_empty()).then(|| div().child(format!("Marked then: {}", then.join(", "))))
        });
        let waiting = (self.why.is_none() && self.reading.is_some()).then(|| {
            soon(
                "why-reading",
                div()
                    .text_color(rgb(palette.muted))
                    .child("Reading both\u{2026}"),
            )
        });
        let failed = self.failed.as_ref().map(|why| {
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(palette.danger))
                        .child(format!("It couldn\u{2019}t be read: {why}")),
                )
                .child(
                    Button::new("why-again", "Try again")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.read(cx))),
                )
        });
        div()
            .debug_selector(|| "why".to_owned())
            .flex()
            .flex_col()
            .gap(px(S2))
            .p(px(S3))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .child(self.head(words, palette, cx))
            .children(lead.map(|lead| div().text_color(rgb(palette.muted)).child(lead)))
            .children(marked)
            .children(waiting)
            .children(failed)
            .children(
                self.why
                    .as_ref()
                    .and_then(|why| self.split(why, palette, cx)),
            )
    }
}

/// Opens it over `reader`.
pub(super) fn open(
    reader: WeakEntity<Reader>,
    asked: WhyAsked,
    cx: &mut App,
) -> gpui::Entity<WhyView> {
    cx.new(|cx| WhyView::new(reader, asked, cx))
}

/// Under a chart, that a stretch of time is far from the rest, and a press
/// to say why.
pub(super) fn outlier_line(
    id: impl Into<gpui::ElementId>,
    said: String,
    palette: &Palette,
    ask: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .small()
        .text_color(rgb(palette.muted))
        .child(div().min_w_0().truncate().child(said))
        .child(
            Button::new(id, "Why?")
                .small()
                .render(palette)
                .debug_selector(|| "why-outlier".to_owned())
                .on_click(move |_, window, cx| ask(window, cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, before: f64, now: f64) -> Part {
        Part {
            value: Some(name.into()),
            called: None,
            now: Some(now),
            before: Some(before),
            made: now - before,
            mix: 0.,
        }
    }

    fn asked() -> WhyAsked {
        WhyAsked {
            title: "February 2013".to_owned(),
            measure: "flights".to_owned(),
            sums: true,
            so_far: false,
            within: None,
            others: vec![Other {
                against: Against::Before,
                said: "January 2013".to_owned(),
                sql: String::new(),
                days: Some((28, 31)),
                many: 1,
            }],
            ways: vec![("carrier".into(), None)],
        }
    }

    fn why(parts: Vec<Part>, telling: f64) -> Why {
        let sum = |of: fn(&Part) -> Option<f64>| parts.iter().filter_map(of).sum();
        Why {
            now: Some(sum(|p| p.now)),
            before: Some(sum(|p| p.before)),
            adds: Adds::Up,
            splits: vec![Split {
                way: 0,
                parts,
                rest: None,
                covered: 1.,
                telling,
            }],
        }
    }

    #[test]
    fn a_change_is_said_with_where_it_is_and_what_the_calendar_did() {
        let asked = asked();
        let why = why(
            vec![part("UA", 2000., 1500.), part("AA", 1100., 1300.)],
            0.6,
        );
        assert_eq!(
            asked.change(&why, &asked.others[0]),
            "February 2013: 2,800 flights, down 300 (9.7%) from January 2013."
        );
        assert_eq!(
            asked.lead(&why, &asked.others[0]),
            "It has 28 days and January 2013 31: a day, it is up 0.0%. \
             All of it and more is UA (\u{2212}500), by carrier."
        );
        assert!(
            asked
                .told(&why)
                .contains("By carrier: UA 2,000 to 1,500 (\u{2212}500);")
        );
    }

    #[test]
    fn what_more_than_tripled_is_said_in_times() {
        let asked = asked();
        let why = why(vec![part("UA", 100., 1170.)], 0.6);
        assert_eq!(
            asked.change(&why, &asked.others[0]),
            "February 2013: 1,170 flights, 11.7 times January 2013, which had 100."
        );
    }

    #[test]
    fn alike_everywhere_names_nobody() {
        let asked = asked();
        let why = why(vec![part("UA", 1000., 900.), part("AA", 1000., 899.)], 0.01);
        assert!(
            asked
                .lead(&why, &asked.others[0])
                .ends_with("no one part made it.")
        );
    }

    #[test]
    fn what_went_against_it_is_shown_too() {
        let mut parts: Vec<Part> = (0..9)
            .map(|n| part("fell", 10. + f64::from(n), 0.))
            .collect();
        parts.push(part("rose", 0., 4.));
        let (rows, left) = shown(&parts, -100., Adds::Up);
        assert_eq!(rows.len(), WITH + 1);
        assert_eq!(rows.last().unwrap().said(), Some("rose"));
        assert_eq!(left.len(), 3);
    }
}
