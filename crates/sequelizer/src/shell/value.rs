//! The panel that sets what a filter holds: a value typed, a day said
//! from today, or a list's values ticked, by their names and with how many
//! rows each has. One for Questions and Dashboards; it says what was picked
//! and keeps nothing.

pub(super) mod listing;

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, Focusable as _, IntoElement, ParentElement,
    Render, Stateful, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_context::ask::bounds::Bounds;
use sequelizer_context::ask::period::Stretch;
use sequelizer_engine::filter::Family;
use sequelizer_engine::question::{Accepts, Blank, called};
use sequelizer_engine::result::{Cell, Page};

use self::listing::Listing;
use super::filters::{EDITOR, FIND, LIST, holds, mark, row, value_row};
use super::questions::reader::Reader;
use super::questions::sheet::{Value, source_in};
use super::questions::today;
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::motion::soon;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow, segmented};
use crate::units;

/// The filter holds this now.
pub(super) struct ValuePicked(pub Value);

pub(super) struct ValuePicker {
    blank: Blank,
    field: Entity<TextField>,
    /// A list's values, ticked.
    chosen: Vec<Box<str>>,
    /// What is ticked is left out, and the rest kept.
    left_out: bool,
    /// Whether leaving values out can be picked.
    may_leave_out: bool,
    /// What it held as the panel opened.
    held: Value,
    /// What the list's column holds, which says what else can be typed.
    family: Family,
    known: Known,
    _events: Subscription,
    reading: Option<Task<()>>,
}

/// What a list can be set to.
enum Known {
    /// The column's commonest, from the server's statistics: all that is
    /// said without reading its rows.
    Common(Vec<(Box<str>, f32)>),
    Listed {
        listing: Box<Listing>,
        /// Those read last, and whether there are more.
        choices: Vec<Choice>,
        more: bool,
        /// What was typed as they were read.
        typed: Box<str>,
    },
}

/// A value, what it is called and how many rows it has.
struct Choice {
    value: Box<str>,
    called: Option<Box<str>>,
    rows: u64,
}

/// A value drawn in the list.
struct Line<'a> {
    value: &'a str,
    called: Option<&'a str>,
    /// How many of the rows it has.
    aside: Option<String>,
    /// None of the rows has it, as the other filters are.
    gone: bool,
}

/// What is typed, taken as more than one value.
struct Way {
    said: String,
    value: Value,
    /// Return takes it before a value of the list.
    goes_first: bool,
}

/// How long typing rests before the server is asked.
const RESTS: Duration = Duration::from_millis(180);

impl EventEmitter<ValuePicked> for ValuePicker {}

/// The times a filter is often set to, said so they move with today.
const TIMES: [&str; 8] = [
    "last 7 days",
    "last 30 days",
    "last 90 days",
    "this month",
    "last month",
    "this quarter",
    "this year",
    "last year",
];

impl ValuePicker {
    /// The panel for `blank`, holding `value`, its field ready to type in.
    pub(super) fn new(
        blank: Blank,
        value: &Value,
        (catalog, connection): (&Catalog, Option<&Connection>),
        listing: Option<Listing>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first = value.all().first().map_or("", |v| v);
        let family = blank.from.as_deref().and_then(|from| {
            let (table, column) = source_in(catalog, from)?;
            let columns = &catalog.get(&table)?.columns;
            let column = columns.iter().find(|known| known.name == column)?;
            Some(Family::of(&column.type_name))
        });
        let family = family.unwrap_or(Family::Other);
        let (typed, chosen, placeholder) = match blank.accepts {
            Accepts::List if matches!(value, Value::Holds(_) | Value::Range(_)) => {
                (first, Vec::new(), "Find a value")
            }
            Accepts::List if family == Family::Number => {
                ("", value.all().to_vec(), "A value, 10 to 50, over 100")
            }
            Accepts::List => ("", value.all().to_vec(), "Find a value"),
            Accepts::Date => (first, Vec::new(), "Last month, 2025, Mar 2025, 2026-10-05"),
            Accepts::Number => (first, Vec::new(), "A number"),
            Accepts::Text => (first, Vec::new(), "Text"),
        };
        let field = cx.new(|cx| {
            TextField::new(typed, cx)
                .frameless()
                .with_placeholder(placeholder)
        });
        let events = cx.subscribe(&field, |view, _, event: &FieldEvent, cx| {
            match event {
                FieldEvent::Submit => view.take_typed(cx),
                FieldEvent::Changed => view.look_further(cx),
            }
            cx.notify();
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        let listing = listing.filter(|_| blank.accepts == Accepts::List);
        let reading = match &listing {
            Some(listing) => {
                let held = if matches!(value, Value::Holds(_)) {
                    first
                } else {
                    ""
                };
                Self::read(listing, held, Duration::ZERO, cx)
            }
            None => Self::read_common(&blank, catalog, connection, cx),
        };
        Self {
            blank,
            field,
            chosen,
            left_out: matches!(value, Value::AllBut(_)),
            may_leave_out: false,
            held: value.clone(), // the filter keeps its own
            family,
            known: listing.map_or_else(
                || Known::Common(Vec::new()),
                |listing| Known::Listed {
                    listing: Box::new(listing),
                    choices: Vec::new(),
                    more: false,
                    typed: "".into(),
                },
            ),
            _events: events,
            reading,
        }
    }

    /// Values can be left out as well as picked.
    pub(super) const fn may_leave_out(mut self) -> Self {
        self.may_leave_out = matches!(self.blank.accepts, Accepts::List) && self.blank.many;
        self
    }

    fn read_common(
        blank: &Blank,
        catalog: &Catalog,
        connection: Option<&Connection>,
        cx: &Context<Self>,
    ) -> Option<Task<()>> {
        let from = blank.from.as_deref();
        let from = from.filter(|_| blank.accepts == Accepts::List)?;
        let (table, column) = source_in(catalog, from)?;
        let reading = connection?.common_values(&table.schema, &table.table, &column);
        Some(cx.spawn(async move |view, cx| {
            // Statistics that can't be read leave typing a value.
            let values = reading.await.unwrap_or_default();
            view.update(cx, |view, cx| {
                view.known = Known::Common(values.into_iter().collect());
                view.reading = None;
                cx.notify();
            })
            // The panel closed meanwhile.
            .ok();
        }))
    }

    /// Reads the values that hold `typed`, once typing has rested.
    fn read(
        listing: &Listing,
        typed: &str,
        rests: Duration,
        cx: &Context<Self>,
    ) -> Option<Task<()>> {
        let sql = listing.sql(typed)?;
        let reader = listing.reader().clone(); // a handle on the window's reader
        let asked: Box<str> = typed.into();
        Some(cx.spawn(async move |view, cx| {
            if !rests.is_zero() {
                cx.background_executor().timer(rests).await;
            }
            let read = Reader::read(&reader, &sql, listing::MOST, cx).await;
            view.update(cx, |view, cx| {
                view.reading = None;
                // One that can't be read leaves typing a value.
                if let (
                    Ok((_, page)),
                    Known::Listed {
                        choices,
                        more,
                        typed,
                        ..
                    },
                ) = (read, &mut view.known)
                {
                    let most = usize::try_from(listing::MOST).unwrap_or(usize::MAX);
                    *more = page.rows() > most;
                    *choices = (0..page.rows().min(most))
                        .filter_map(|row| choice(&page, row))
                        .collect();
                    *typed = asked;
                }
                // What is held already is called by its name from here on.
                view.note_names(&view.chosen, cx);
                cx.notify();
            })
            // The panel closed meanwhile.
            .ok();
        }))
    }

    /// What is typed is looked for on the server where not every value is
    /// here; otherwise among those here, at once.
    fn look_further(&mut self, cx: &mut Context<Self>) {
        let Known::Listed {
            listing,
            more,
            typed: read,
            ..
        } = &self.known
        else {
            return;
        };
        let typed = self.field.read(cx).text().trim();
        if *more || !read.is_empty() && !holds(typed, read) || self.reading.is_some() {
            let next = Self::read(listing, typed, RESTS, cx);
            if self.reading.is_some() {
                listing
                    .reader()
                    .update(cx, |reader, cx| reader.stop(cx))
                    // The window is closing.
                    .ok();
            }
            self.reading = next;
        }
    }

    /// The filter holds this now; what its values are called is kept for
    /// where they are drawn.
    fn picked(&self, value: Value, cx: &mut Context<Self>) {
        self.note_names(value.all(), cx);
        cx.emit(ValuePicked(value));
    }

    fn note_names(&self, values: &[Box<str>], cx: &mut Context<Self>) {
        if let (
            Known::Listed {
                listing, choices, ..
            },
            Some(source),
        ) = (&self.known, &self.blank.from)
        {
            let picked = choices
                .iter()
                .filter(|choice| values.contains(&choice.value));
            let names =
                picked.filter_map(|choice| Some((&choice.value, choice.called.as_deref()?)));
            for (value, called) in names {
                listing
                    .reader()
                    .update(cx, |reader, _| reader.note_name(source, value, called))
                    // The window is closing.
                    .ok();
            }
        }
    }

    /// Return, or Apply: what is typed is the value; an empty box in a
    /// list applies what is ticked.
    fn take_typed(&mut self, cx: &mut Context<Self>) {
        let typed: Box<str> = self.field.read(cx).text().trim().into();
        if self.blank.accepts == Accepts::List {
            if typed.is_empty() {
                let chosen = std::mem::take(&mut self.chosen);
                let value = match (chosen.is_empty(), self.left_out) {
                    (true, _) => Value::Any,
                    (false, true) => Value::AllBut(chosen),
                    (false, false) => Value::Many(chosen),
                };
                self.picked(value, cx);
            } else if let Some(way) = self.way(&typed).filter(|way| way.goes_first) {
                self.picked(way.value, cx);
            } else {
                // A name typed is the value it names; the first found
                // where that leaves one.
                let value = self.named(&typed).unwrap_or(typed);
                self.choose_value(&value, cx);
            }
        } else if self.blank.accepts == Accepts::Date
            && !typed.is_empty()
            && Stretch::said(&typed, today()).is_none()
        {
            // It says so itself, under what is typed: nothing is asked.
            cx.notify();
        } else {
            cx.emit(ValuePicked(if typed.is_empty() {
                Value::Any
            } else {
                Value::One(typed)
            }));
        }
    }

    /// What is typed taken as more than one value: a range of numbers,
    /// those that hold it, or every one found by it where they have names.
    fn way(&self, typed: &str) -> Option<Way> {
        // Where only values can be picked, or some are left out, it isn't.
        if typed.is_empty() || self.left_out || !self.may_leave_out {
            return None;
        }
        let (choices, whole): (&[Choice], bool) = match &self.known {
            Known::Listed { choices, more, .. } => (choices, !more && self.reading.is_none()),
            Known::Common(_) => (&[], false),
        };
        if choices.iter().any(|choice| choice.called.is_some()) {
            let found = choices.iter().filter(|choice| choice.holds(typed));
            // The filter's own copies.
            let found: Vec<Box<str>> = found.map(|choice| choice.value.clone()).collect();
            return (whole && found.len() > 1).then(|| Way {
                said: format!("All {} with \u{201c}{typed}\u{201d}", found.len()),
                value: Value::Many(found),
                goes_first: false,
            });
        }
        match self.family {
            Family::Number => Bounds::said(typed).map(|range| Way {
                said: called(&range.says()),
                value: Value::Range(range.says().into()),
                goes_first: true,
            }),
            Family::Text => Some(Way {
                said: format!("Any that holds \u{201c}{typed}\u{201d}"),
                value: Value::Holds(typed.into()),
                goes_first: whole && self.named(typed).is_none(),
            }),
            _ => None,
        }
    }

    /// A value of a list pressed: the one, or one more or less of many.
    fn choose_value(&mut self, value: &str, cx: &mut Context<Self>) {
        if !self.blank.many {
            self.picked(Value::Many(vec![value.into()]), cx);
            return;
        }
        match self.chosen.iter().position(|v| **v == *value) {
            Some(at) => {
                self.chosen.remove(at);
            }
            None => self.chosen.push(value.into()),
        }
        self.field.update(cx, |field, cx| field.set_text("", cx));
        cx.notify();
    }

    /// What is typed comes to, then the times often picked.
    fn times(typed: &str, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let now = today();
        let comes_to = |text: &str| Stretch::said(text, now).map(|held| held.days(now));
        let aside = |text: String| {
            div()
                .flex_none()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        let listed = |text: &str| {
            let mut times = TIMES.iter();
            times.any(|time| time.eq_ignore_ascii_case(text))
        };
        let own = (!typed.is_empty() && !listed(typed)).then(|| {
            let line = row().px(px(S2)).debug_selector(|| "time-typed".to_owned());
            match comes_to(typed) {
                Some(days) => line.child(aside(days)),
                None => line.child(aside(
                    "Not a time yet. Try 2025, or 2025-01-01 to 2025-03-31.".to_owned(),
                )),
            }
            .into_any_element()
        });
        let times = TIMES.into_iter().map(|time| {
            let called = called(time);
            value_row(time, called, typed.eq_ignore_ascii_case(time), palette)
                .debug_selector(move || format!("time-{time}"))
                .children(comes_to(time).map(aside))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ValuePicked(Value::One(time.into())));
                }))
                .into_any_element()
        });
        own.into_iter().chain(times).collect()
    }

    /// The value `typed` names: exactly, or as the only one that holds it.
    fn named(&self, typed: &str) -> Option<Box<str>> {
        let Known::Listed { choices, .. } = &self.known else {
            return None;
        };
        if choices.iter().any(|choice| *choice.value == *typed) {
            return Some(typed.into());
        }
        let mut held = choices.iter().filter(|choice| choice.holds(typed));
        let first = held.next()?;
        let said = |choice: &Choice| {
            let mut called = choice.called.iter();
            called.any(|called| called.eq_ignore_ascii_case(typed))
        };
        let exact = choices.iter().find(|choice| said(choice));
        let only = held.next().is_none().then_some(first);
        Some(exact.or(only)?.value.clone()) // ticked, and still listed
    }

    /// The values known, with what is said at each one's right.
    fn lines(&self) -> Vec<Line<'_>> {
        match &self.known {
            Known::Common(common) => common
                .iter()
                .map(|(value, share)| Line {
                    value,
                    called: None,
                    aside: Some(units::percent(*share)),
                    gone: false,
                })
                .collect(),
            Known::Listed {
                listing, choices, ..
            } => choices
                .iter()
                .map(|choice| Line {
                    value: &choice.value,
                    called: choice.called.as_deref(),
                    aside: listing.counts().then(|| units::grouped(choice.rows)),
                    gone: listing.counts() && choice.rows == 0,
                })
                .collect(),
        }
    }

    /// A list's values: those ticked that aren't listed, those that are,
    /// and what is typed.
    fn values(&self, typed: &str, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let lines = self.lines();
        let listed = |value: &str| lines.iter().any(|line| line.value == value);
        let bare = |value| Line {
            value,
            called: None,
            aside: None,
            gone: false,
        };
        let own: Vec<Line<'_>> = self
            .chosen
            .iter()
            .filter(|value| !listed(value))
            .map(|value| bare(value))
            .collect();
        let way = self.way(typed);
        let is_range = way
            .as_ref()
            .is_some_and(|w| matches!(w.value, Value::Range(_)));
        let new = (!typed.is_empty() && self.reading.is_none() && self.named(typed).is_none())
            .then(|| bare(typed))
            .filter(|_| !is_range)
            .filter(|_| !listed(typed) && !self.chosen.iter().any(|v| **v == *typed));
        let nothing = lines.is_empty() && own.is_empty() && new.is_none() && way.is_none();
        let way = way.map(|way| {
            value_row("value-way", way.said, way.value == self.held, palette)
                .debug_selector(|| "value-way".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    // The line may be pressed again.
                    view.picked(way.value.clone(), cx);
                }))
                .into_any_element()
        });
        let all = own.into_iter().chain(lines).chain(new);
        let lines = all
            .filter(|line| {
                holds(line.value, typed) || line.called.is_some_and(|called| holds(called, typed))
            })
            .enumerate()
            .map(|(at, line)| self.value_line(at, &line, palette, cx))
            .chain(nothing.then(|| self.nothing(palette)))
            .chain(self.further(palette).filter(|_| !is_range));
        way.into_iter().chain(lines).collect()
    }

    fn value_line(
        &self,
        at: usize,
        line: &Line<'_>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let on = self.chosen.iter().any(|value| **value == *line.value);
        // The press's own copy of the value.
        let taken: Box<str> = line.value.into();
        let words = line.called.unwrap_or(line.value).to_owned();
        let aside = |text: String| {
            div()
                .flex_none()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(text)
        };
        value_row(("value", at), words, on, palette)
            .debug_selector(move || format!("value-{at}"))
            .when(line.gone && !on, |row| row.text_color(rgb(palette.muted)))
            .children(line.called.map(|_| aside(line.value.to_owned())))
            .children(line.aside.clone().map(aside))
            .on_click(cx.listener(move |view, _, _, cx| view.choose_value(&taken, cx)))
            .into_any_element()
    }

    /// What stands where no value does.
    fn nothing(&self, palette: &Palette) -> AnyElement {
        let line = |words: &'static str| {
            div()
                .p(px(S2))
                .small()
                .text_color(rgb(palette.muted))
                .child(words)
        };
        if self.reading.is_some() {
            soon("values-reading", line("Reading\u{2026}")).into_any_element()
        } else {
            line("Type a value").into_any_element()
        }
    }

    /// There are more than are listed.
    fn further(&self, palette: &Palette) -> Option<AnyElement> {
        let Known::Listed { more: true, .. } = &self.known else {
            return None;
        };
        let words = format!("The first {}. Type to find the others.", listing::MOST);
        Some(
            div()
                .p(px(S2))
                .caption()
                .text_color(rgb(palette.muted))
                .child(words)
                .into_any_element(),
        )
    }

    /// What the counts are held to, over the list.
    fn counted_with(&self, palette: &Palette) -> Option<Div> {
        let Known::Listed { listing, .. } = &self.known else {
            return None;
        };
        let line = div().px(px(S3)).pt(px(S2)).caption();
        Some(
            line.text_color(rgb(palette.muted))
                .debug_selector(|| "values-counted-with".to_owned())
                .child(listing.said()?),
        )
    }
}

impl Choice {
    fn holds(&self, typed: &str) -> bool {
        let mut called = self.called.iter();
        holds(&self.value, typed) || called.any(|called| holds(called, typed))
    }
}

/// Row `row` of a list read: a value, its name and its rows.
fn choice(page: &Page, row: usize) -> Option<Choice> {
    let text = |column| match page.cell(row, column) {
        Some(Cell::Text { text, .. }) => Some(text),
        Some(Cell::Null) | None => None,
    };
    let value = text(0)?;
    Some(Choice {
        value: value.into(),
        called: text(1)
            .map(str::trim)
            .filter(|called| !called.is_empty() && *called != value)
            .map(Into::into),
        rows: text(2).and_then(|n| n.parse().ok()).unwrap_or_default(),
    })
}

impl Render for ValuePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let typed = self.field.read(cx).text().trim();
        let list = match self.blank.accepts {
            Accepts::List => self.values(typed, palette, cx),
            Accepts::Date => Self::times(typed, palette, cx),
            Accepts::Text | Accepts::Number => Vec::new(),
        };
        let any = self.blank.may_be_empty.then(|| {
            let on = self.chosen.is_empty() && typed.is_empty();
            value_row("value-any", "Any", on, palette)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ValuePicked(Value::Any))))
        });
        let kept = self.may_leave_out.then(|| {
            segmented(
                palette,
                "value-kept",
                [(false, "Is", None), (true, "Is not", None)],
                self.left_out,
                cx,
                |view, left_out, _, cx| {
                    view.left_out = left_out;
                    cx.notify();
                },
            )
        });
        panel("value-pick", window, palette)
            .child(if self.blank.accepts == Accepts::List {
                search_row(&self.field, palette)
            } else {
                typed_row(&self.field, palette)
            })
            .children(self.counted_with(palette))
            .child(
                div()
                    .id("value-list")
                    .max_h(px(LIST))
                    .overflow_y_scroll()
                    .p(px(S1))
                    .children(any)
                    .children(list),
            )
            .child(
                footer(palette).children(kept).child(div().flex_1()).child(
                    Button::new("value-apply", "Apply")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.take_typed(cx))),
                ),
            )
    }
}

/// A panel's ground.
pub(in crate::shell) fn panel(
    id: &'static str,
    window: &Window,
    palette: &Palette,
) -> Stateful<Div> {
    // Never wider than a narrow window has room for.
    let width = EDITOR.min(f32::from(window.viewport_size().width) - S3 * 2.);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .occlude()
        .mt(px(S1))
        .w(px(width))
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .shadow(popover_shadow(palette))
        .body()
        .text_color(rgb(palette.work_text))
}

/// The box at a panel's top, with no box of its own.
pub(in crate::shell) fn search_row(field: &Entity<TextField>, palette: &Palette) -> Div {
    head_row(palette)
        .child(mark(Some(Icon::Search), palette.muted))
        // An entity handle is a cheap reference.
        .child(div().flex_1().min_w_0().child(field.clone()))
}

fn typed_row(field: &Entity<TextField>, palette: &Palette) -> Div {
    head_row(palette)
        .child(mark(Some(Icon::Edit), palette.muted))
        // An entity handle is a cheap reference.
        .child(div().flex_1().min_w_0().child(field.clone()))
}

fn head_row(palette: &Palette) -> Div {
    row()
        .h(px(FIND))
        .px(px(S3))
        .border_b_1()
        .border_color(rgb(palette.border))
}

/// A panel's foot, what it does at the right.
pub(in crate::shell) fn footer(palette: &Palette) -> Div {
    row()
        .h(px(FIND + S1))
        .px(px(S2))
        .justify_end()
        .border_t_1()
        .border_color(rgb(palette.border))
}
