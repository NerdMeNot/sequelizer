//! The small panels over a question's page: a filter's value, a table to
//! join, how an entry of "For each" is gathered, and the page's own menu.
//! Flat rows of one height, no boxes.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Stateful, Styled,
    Subscription, Task, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_context::ask::period::Day;
use sequelizer_engine::question::{Accepts, Blank};

use super::column::{ColumnPick, share_said};
use super::sheet::{Value, source_in};
use super::{Questions, QuestionsEvent, today};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::filters::{EDITOR, FIND, LIST, holds, mark, row, value_row};
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, menu_panel, menu_row, menu_rule, popover_shadow};

/// The panel open over the page.
pub(super) enum Pop {
    /// A column for a filter, a sum or a grouping.
    Column(ColumnPick),
    /// This filter's value.
    Value(ValuePick),
    /// A table to join.
    Join,
    /// Rename, star, delete.
    More,
}

pub(super) struct ValuePick {
    pub blank: Box<str>,
    field: Entity<TextField>,
    chosen: Vec<Box<str>>,
    common: Vec<(Box<str>, f32)>,
    _events: Subscription,
    _reading: Option<Task<()>>,
}

/// Days a date filter is often set to, said so they move with today.
const DAYS: [&str; 6] = [
    "7 days ago",
    "30 days ago",
    "90 days ago",
    "start of this month",
    "start of this year",
    "1 year ago",
];

impl Questions {
    /// Opens filter `name`'s panel.
    pub(super) fn pick_value(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(blank) = open.sheet.blank(name) else {
            return;
        };
        let value = open.sheet.value(blank);
        let (typed, chosen, placeholder) = match blank.accepts {
            Accepts::List => ("", value.all().to_vec(), "Find a value"),
            Accepts::Date => (
                value.all().first().map_or("", |v| v),
                Vec::new(),
                "2026-10-05",
            ),
            Accepts::Number => (
                value.all().first().map_or("", |v| v),
                Vec::new(),
                "A number",
            ),
            Accepts::Text => (value.all().first().map_or("", |v| v), Vec::new(), "Text"),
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
            .and_then(|from| source_in(&self.source.catalog, from));
        let reading = match (&source, self.reader.read(cx).window()) {
            (Some((table, column)), Some(connection)) => {
                Some(connection.common_values(&table.schema, &table.table, column))
            }
            _ => None,
        };
        let reading = reading.map(|reading| {
            cx.spawn(async move |view, cx| {
                // Statistics that can't be read leave typing a value.
                let values = reading.await.unwrap_or_default();
                view.update(cx, |view, cx| {
                    if let Some(pick) = view.value_pick_mut() {
                        pick.common = values.into_iter().collect();
                    }
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
            })
        });
        let pick = ValuePick {
            blank: name.into(),
            field,
            chosen,
            common: Vec::new(),
            _events: events,
            _reading: reading,
        };
        if let Some(open) = &mut self.open {
            open.pop = Some(Pop::Value(pick));
        }
        cx.notify();
    }

    fn value_pick_mut(&mut self) -> Option<&mut ValuePick> {
        match self.open.as_mut()?.pop.as_mut()? {
            Pop::Value(pick) => Some(pick),
            _ => None,
        }
    }

    /// Return in the panel: what is typed is the value; an empty box in a
    /// list applies what is ticked.
    fn take_typed(&mut self, cx: &mut Context<Self>) {
        let Some(Pop::Value(pick)) = self.open.as_ref().and_then(|open| open.pop.as_ref()) else {
            return;
        };
        let typed: Box<str> = pick.field.read(cx).text().trim().into();
        let listed = self
            .open
            .as_ref()
            .and_then(|open| open.sheet.blank(&pick.blank))
            .is_some_and(|blank| blank.accepts == Accepts::List);
        if !listed {
            let value = if typed.is_empty() {
                Value::Any
            } else {
                Value::One(typed)
            };
            self.set_value(value, cx);
        } else if typed.is_empty() {
            self.apply_chosen(cx);
        } else {
            self.choose_value(&typed, cx);
        }
    }

    /// A value of a list pressed: the one, or one more or less of many.
    fn choose_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let many = match &self.open {
            Some(open) => match &open.pop {
                Some(Pop::Value(pick)) => open
                    .sheet
                    .blank(&pick.blank)
                    .is_some_and(|blank| blank.many),
                _ => return,
            },
            None => return,
        };
        if !many {
            self.set_value(Value::Many(vec![value.into()]), cx);
            return;
        }
        if let Some(pick) = self.value_pick_mut() {
            match pick.chosen.iter().position(|v| **v == *value) {
                Some(at) => {
                    pick.chosen.remove(at);
                }
                None => pick.chosen.push(value.into()),
            }
            pick.field.update(cx, |field, cx| field.set_text("", cx));
        }
        cx.notify();
    }

    fn apply_chosen(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.value_pick_mut() else {
            return;
        };
        let chosen = std::mem::take(&mut pick.chosen);
        let value = if chosen.is_empty() {
            Value::Any
        } else {
            Value::Many(chosen)
        };
        self.set_value(value, cx);
    }

    /// The filter holds this now: its panel closes and the question is
    /// answered again.
    fn set_value(&mut self, value: Value, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if let Some(Pop::Value(pick)) = open.pop.take() {
            open.sheet.set_value(&pick.blank, value);
        }
        self.run(cx);
    }

    fn value_panel(
        pick: &ValuePick,
        blank: &Blank,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let typed = pick.field.read(cx).text().trim();
        let list = match blank.accepts {
            Accepts::List => Self::values(pick, blank, typed, palette, cx),
            Accepts::Date => DAYS
                .into_iter()
                .map(|day| {
                    let on = typed == day;
                    let falls =
                        Day::said(day, today()).map(|day| format!("{} {}", day.short(), day.year));
                    value_row(day, sequelizer_engine::question::called(day), on, palette)
                        .child(
                            div()
                                .flex_none()
                                .caption()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .children(falls),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.set_value(Value::One(day.into()), cx);
                        }))
                        .into_any_element()
                })
                .collect(),
            Accepts::Text | Accepts::Number => Vec::new(),
        };
        let any = blank.may_be_empty.then(|| {
            value_row(
                "value-any",
                "Any",
                pick.chosen.is_empty() && typed.is_empty(),
                palette,
            )
            .on_click(cx.listener(|view, _, _, cx| view.set_value(Value::Any, cx)))
        });
        panel("value-pick", window, palette, cx)
            .child(if blank.accepts == Accepts::List {
                search_row(&pick.field, palette)
            } else {
                typed_row(&pick.field, palette)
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
            .into_any_element()
    }

    /// A list's values: those ticked that statistics don't hold, the
    /// commonest, and what is typed.
    fn values(
        pick: &ValuePick,
        blank: &Blank,
        typed: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let known = |value: &str| pick.common.iter().any(|(v, _)| **v == *value);
        let own = pick
            .chosen
            .iter()
            .filter(|value| !known(value))
            .map(|value| (&**value, None));
        let common = pick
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
                let on = pick.chosen.iter().any(|v| **v == *value);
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
            .chain((all.is_empty() && blank.from.is_some()).then(|| {
                div()
                    .p(px(S2))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Type a value")
                    .into_any_element()
            }))
            .collect()
    }

    // ---- The page's own menu ----

    fn more_menu(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Some(kept) = self.open.as_ref().and_then(|open| open.kept.as_ref()) else {
            return div().into_any_element();
        };
        let (id, starred) = (kept.id, kept.starred);
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .child(
                menu_row(
                    "question-star",
                    if starred { "Remove the star" } else { "Star" },
                    None,
                    true,
                    palette,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.close_pop(cx);
                    view.star(id, !starred, cx);
                })),
            )
            .child(
                menu_row(
                    "question-tell",
                    "Rename or move\u{2026}",
                    None,
                    true,
                    palette,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.close_pop(cx);
                    if let Some(question) = view.list.iter().find(|q| q.id == id) {
                        // The sheet's own copy: it is edited there.
                        cx.emit(QuestionsEvent::Tell(Box::new(question.clone())));
                    }
                })),
            )
            .child(menu_rule(palette))
            .child(
                menu_row("question-delete", "Delete\u{2026}", None, true, palette).on_click(
                    cx.listener(move |view, _, window, cx| {
                        view.close_pop(cx);
                        view.ask_forget(id, window, cx);
                    }),
                ),
            )
            .into_any_element()
    }

    pub(super) fn close_pop(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.pop = None;
        }
        cx.notify();
    }

    /// The panel open, under what opened it; the caller places it where
    /// `wanted` says it belongs.
    pub(super) fn pop(
        &self,
        wanted: impl Fn(&Pop) -> bool,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.open.as_ref()?;
        let shown = open.pop.as_ref().filter(|pop| wanted(pop))?;
        let panel = match shown {
            Pop::Column(pick) => Self::column_panel(pick, window, palette, cx),
            Pop::Value(pick) => {
                let blank = open.sheet.blank(&pick.blank)?;
                Self::value_panel(pick, blank, window, palette, cx)
            }
            Pop::Join => self.join_panel(window, palette, cx),
            Pop::More => self.more_menu(palette, cx),
        };
        Some(
            div()
                .absolute()
                .top_full()
                .left_0()
                .child(crate::ui::backdrop(window, cx, Self::close_pop))
                .child(deferred(anchored().snap_to_window().child(panel)).with_priority(1))
                .into_any_element(),
        )
    }
}

/// A panel's ground.
pub(super) fn panel(
    id: &'static str,
    window: &Window,
    palette: &Palette,
    _: &Context<Questions>,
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
pub(super) fn search_row(field: &Entity<TextField>, palette: &Palette) -> Div {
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
pub(super) fn footer(palette: &Palette) -> Div {
    row()
        .h(px(FIND + S1))
        .px(px(S2))
        .justify_end()
        .border_t_1()
        .border_color(rgb(palette.border))
}
