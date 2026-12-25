//! The panel that sets what a filter holds: a value typed, a day said
//! from today, or a list's values ticked. One for Questions and
//! Dashboards; it says what was picked and keeps nothing.

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, Focusable as _, IntoElement, ParentElement,
    Render, Stateful, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_context::ask::period::Stretch;
use sequelizer_engine::question::{Accepts, Blank};

use super::filters::{EDITOR, FIND, LIST, holds, mark, row, value_row};
use super::questions::column::share_said;
use super::questions::sheet::{Value, source_in};
use super::questions::today;
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, popover_shadow};

/// The filter holds this now.
pub(super) struct ValuePicked(pub Value);

pub(super) struct ValuePicker {
    blank: Blank,
    field: Entity<TextField>,
    /// A list's values, ticked.
    chosen: Vec<Box<str>>,
    /// The column's commonest, from the server's statistics.
    common: Vec<(Box<str>, f32)>,
    _events: Subscription,
    _reading: Option<Task<()>>,
}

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
        catalog: &Catalog,
        connection: Option<&Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first = value.all().first().map_or("", |v| v);
        let (typed, chosen, placeholder) = match blank.accepts {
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
            if let FieldEvent::Submit = event {
                view.take_typed(cx);
            }
            cx.notify();
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        let source = blank
            .from
            .as_deref()
            .filter(|_| blank.accepts == Accepts::List)
            .and_then(|from| source_in(catalog, from));
        let reading = source.zip(connection).map(|((table, column), connection)| {
            let reading = connection.common_values(&table.schema, &table.table, &column);
            cx.spawn(async move |view, cx| {
                // Statistics that can't be read leave typing a value.
                let values = reading.await.unwrap_or_default();
                view.update(cx, |view: &mut Self, cx| {
                    view.common = values.into_iter().collect();
                    cx.notify();
                })
                // The panel closed meanwhile.
                .ok();
            })
        });
        Self {
            blank,
            field,
            chosen,
            common: Vec::new(),
            _events: events,
            _reading: reading,
        }
    }

    /// Return, or Apply: what is typed is the value; an empty box in a
    /// list applies what is ticked.
    fn take_typed(&mut self, cx: &mut Context<Self>) {
        let typed: Box<str> = self.field.read(cx).text().trim().into();
        if self.blank.accepts == Accepts::List {
            if typed.is_empty() {
                let chosen = std::mem::take(&mut self.chosen);
                cx.emit(ValuePicked(if chosen.is_empty() {
                    Value::Any
                } else {
                    Value::Many(chosen)
                }));
            } else {
                self.choose_value(&typed, cx);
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

    /// A value of a list pressed: the one, or one more or less of many.
    fn choose_value(&mut self, value: &str, cx: &mut Context<Self>) {
        if !self.blank.many {
            cx.emit(ValuePicked(Value::Many(vec![value.into()])));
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
            let called = sequelizer_engine::question::called(time);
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

    /// A list's values: those ticked that statistics don't hold, the
    /// commonest, and what is typed.
    fn values(&self, typed: &str, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let known = |value: &str| self.common.iter().any(|(v, _)| **v == *value);
        let own = self
            .chosen
            .iter()
            .filter(|value| !known(value))
            .map(|value| (&**value, None));
        let common = self
            .common
            .iter()
            .map(|(value, share)| (&**value, Some(*share)));
        let all: Vec<(&str, Option<f32>)> = own.chain(common).collect();
        let new = (!typed.is_empty() && !all.iter().any(|(value, _)| *value == typed))
            .then_some((typed, None));
        all.iter()
            .copied()
            .filter(|(value, _)| holds(value, typed))
            .chain(new)
            .enumerate()
            .map(|(at, (value, share))| {
                let on = self.chosen.iter().any(|v| **v == *value);
                // The press's own copy of the value.
                let taken: Box<str> = value.into();
                value_row(("value", at), value.to_owned(), on, palette)
                    .debug_selector(move || format!("value-{at}"))
                    .children(share.map(|share| share_said(share, palette)))
                    .on_click(cx.listener(move |view, _, _, cx| view.choose_value(&taken, cx)))
                    .into_any_element()
            })
            .collect::<Vec<_>>()
            .into_iter()
            .chain((all.is_empty() && self.blank.from.is_some()).then(|| {
                div()
                    .p(px(S2))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Type a value")
                    .into_any_element()
            }))
            .collect()
    }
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
        panel("value-pick", window, palette)
            .child(if self.blank.accepts == Accepts::List {
                search_row(&self.field, palette)
            } else {
                typed_row(&self.field, palette)
            })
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
                footer(palette).child(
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
