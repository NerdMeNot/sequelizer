//! The small panels over a question's page: a filter's value, a table to
//! join, how an entry of "For each" is gathered, and the page's own menu.
//! Flat rows of one height, no boxes.

use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Pixels, Point, Styled, Subscription,
    Window, anchored, deferred, div, prelude::*, px,
};

use super::closer::offers_panel;
use super::column::ColumnPick;
use super::drill::Offers;
use super::sheet::Value;
use super::{Questions, QuestionsEvent};
use crate::shell::dashboards::hears::read_by;
use crate::shell::reshape::ReshapeBox;
use crate::shell::value::listing::{Listing, Other};
use crate::shell::value::{ValuePicked, ValuePicker};
use crate::theme::Palette;
use crate::theme::size::S1;
use crate::ui::{menu_panel, menu_row, menu_rule};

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
    /// The dashboards it can go on.
    Boards,
    /// What can be done with what was pressed on the answer, where it was.
    Offers(Point<Pixels>, Offers),
    /// The box it is changed in, in words.
    Reshape {
        words: Entity<ReshapeBox>,
        _events: Subscription,
    },
}

pub(super) struct ValuePick {
    pub blank: Box<str>,
    picker: Entity<ValuePicker>,
    _events: Subscription,
}

impl Questions {
    /// Opens filter `name`'s panel.
    pub(super) fn pick_value(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(blank) = open.sheet.blank(name) else {
            return;
        };
        let (value, source) = (open.sheet.value(blank), &self.source);
        let blank = blank.clone(); // the panel outlives a change to the question
        let reader = self.reader.read(cx);
        let connection = reader.window().cloned();
        let others: Vec<Other<'_>> = open
            .sheet
            .asks
            .blanks
            .iter()
            .filter(|other| other.name != blank.name)
            .map(|other| Other {
                filter: other,
                value: open.sheet.value(other),
                times: Vec::new(),
            })
            .collect();
        let listing = Listing::new(
            &blank,
            &[read_by(&open.sheet.asks, source)],
            &others,
            source,
            (self.reader.downgrade(), !reader.is_unprotected()),
        );
        let picker = cx.new(|cx| {
            let at = (&*source.catalog, connection.as_ref());
            ValuePicker::new(blank, &value, at, listing, window, cx).may_leave_out()
        });
        let events = cx.subscribe(&picker, |view, _, ValuePicked(value), cx| {
            // The sheet's own copy.
            view.set_value(value.clone(), cx);
        });
        open.pop = Some(Pop::Value(ValuePick {
            blank: name.into(),
            picker,
            _events: events,
        }));
        cx.notify();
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

    /// Closes the box an answer is changed in, stopping what it asks.
    pub(in crate::shell) fn stop_reshaping(&mut self, cx: &mut Context<Self>) {
        let pop = self.open.as_ref().and_then(|open| open.pop.as_ref());
        if matches!(pop, Some(Pop::Reshape { .. })) {
            self.close_pop(cx);
        }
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
            Pop::Offers(_, offers) => offers_panel(offers, palette, cx, Self::take_offer),
            Pop::Column(pick) => Self::column_panel(pick, window, palette, cx),
            // An entity handle is a cheap reference.
            Pop::Value(pick) => pick.picker.clone().into_any_element(),
            Pop::Join => self.join_panel(window, palette, cx),
            Pop::Reshape { words, .. } => Entity::clone(words).into_any_element(),
            Pop::More => self.more_menu(palette, cx),
            Pop::Boards => self.boards_panel(palette, cx)?,
        };
        let at = match shown {
            Pop::Offers(at, _) => Some(*at),
            Pop::Column(pick) => pick.at(),
            _ => None,
        };
        let anchor = anchored().snap_to_window();
        let anchor = at.into_iter().fold(anchor, gpui::Anchored::position);
        Some(
            div()
                .absolute()
                .top_full()
                .left_0()
                .child(crate::ui::backdrop(window, cx, Self::close_pop))
                .child(deferred(anchor.child(panel)).with_priority(1))
                .into_any_element(),
        )
    }
}
