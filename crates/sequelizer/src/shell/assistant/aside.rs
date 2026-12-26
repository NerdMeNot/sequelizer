//! A question asked on the side: it knows the conversation so far, and
//! what is asked after it goes on from where the conversation was, as if
//! it hadn't been asked. Brought in, it is a turn like the others.

use gpui::{Context, Div, ParentElement, Styled, WeakEntity, div, prelude::*, px, rgb};

use super::{Assistant, Turn};
use crate::theme::Palette;
use crate::theme::size::{S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, tip};

impl Assistant {
    /// Sends what the question box holds, asked on the side.
    pub(super) fn submit_aside(&mut self, cx: &mut Context<Self>) {
        if self.composer.read(cx).text().trim().is_empty() {
            return;
        }
        // A question asked another way stays where it was asked.
        self.aside = !self.turns.is_empty() && !self.editing();
        self.submit(cx);
        // Too long, it wasn't sent: it is still in the box.
        self.aside = self.aside && self.composer.read(cx).text().is_empty();
    }

    /// Beside the send button, once something is typed: ask it on the side.
    pub(super) fn aside_button(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let typed = !self.composer.read(cx).text().trim().is_empty();
        (typed && !self.turns.is_empty() && !self.editing()).then(|| {
            Button::new("ask-aside", "On the side")
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .debug_selector(|| "ask-aside".to_owned())
                .tooltip(tip(
                    "Ask it without the conversation going on from it",
                    Some("\u{2303}\u{21b5}"),
                ))
                .on_click(cx.listener(|assistant, _, _, cx| assistant.submit_aside(cx)))
        })
    }

    /// The turn the newest question goes on from.
    pub(super) fn goes_on_from(&self) -> Option<usize> {
        let (newest, before) = self.turns.split_last()?;
        if newest.aside {
            return before.len().checked_sub(1);
        }
        before.iter().rposition(|turn| !turn.aside)
    }

    /// Those asked on the side since the last that wasn't, as the
    /// conversation goes back to that one.
    pub(super) fn leave_asides(&mut self) {
        let Some(conversation) = &mut self.conversation else {
            return;
        };
        let asides = self.turns.iter().rev().take_while(|turn| turn.aside);
        for _ in asides.filter(|turn| turn.again.told) {
            conversation.forget_last();
        }
    }

    /// Whether the turn at `index` was asked on the side and nothing went
    /// on without it yet.
    fn may_bring_in(&self, index: usize) -> bool {
        let since = self.turns.get(index..).unwrap_or_default();
        !since.is_empty() && since.iter().all(|turn| turn.aside) && self.may_retry()
    }

    /// Has the conversation go on from the turn at `index`, asked on the
    /// side, and from those it went on from itself.
    fn bring_in(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.may_bring_in(index) {
            return;
        }
        let upto = self.turns.get(..=index).unwrap_or_default();
        let from = upto.iter().rposition(|turn| !turn.aside);
        let from = from.map_or(0, |main| main + 1);
        for at in from..=index {
            if let Some(turn) = self.turns.get_mut(at) {
                turn.aside = false;
            }
            self.keep_again(at, cx);
        }
        cx.notify();
    }

    /// `row` drawn apart from the conversation, where its turn was asked on
    /// the side.
    pub(super) fn set_apart(
        &self,
        row: Div,
        this: &WeakEntity<Self>,
        (index, turn): (usize, &Turn),
        palette: &Palette,
    ) -> Div {
        row.when(turn.aside, |row| {
            row.pl(px(S3))
                .border_l_2()
                .border_color(rgb(palette.border))
                .child(self.aside_line(this, index, palette))
        })
    }

    /// Over one asked on the side: that it was, and the way in.
    fn aside_line(&self, this: &WeakEntity<Self>, index: usize, palette: &Palette) -> Div {
        let this = WeakEntity::clone(this);
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(S2))
            .caption()
            .text_color(rgb(palette.muted))
            .when(self.may_bring_in(index), |d| {
                d.child(
                    Button::new(("bring-in", index), "Bring it in")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .debug_selector(move || format!("bring-in-{index}"))
                        .tooltip(tip("What you ask next goes on from it", None))
                        .on_click(move |_, _, cx| {
                            this.update(cx, |assistant, cx| assistant.bring_in(index, cx))
                                // The window closed meanwhile.
                                .ok();
                        }),
                )
            })
            .child("On the side")
    }
}
