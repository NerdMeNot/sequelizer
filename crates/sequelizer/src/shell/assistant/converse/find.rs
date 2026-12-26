//! Find in the conversation (⌘F): the turns that say something, one after
//! another. A conversation opened from a search of them all is searched
//! for the same words, so it opens where they are.

use gpui::{
    Context, Div, Entity, Focusable as _, ParentElement, Styled, Subscription, Window, div,
    prelude::*, px, rgb,
};

use super::super::Turn;
use super::{ConverseView, READING, centred, column};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{HAIR, S1, S2, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{icon_button, tip};

/// What is looked for, and where it was found.
pub(super) struct Looking {
    field: Entity<TextField>,
    /// The turns that say it, first to last.
    found: Vec<usize>,
    /// The one of `found` shown.
    at: usize,
    /// Opened for a conversation still being read.
    waits: bool,
    _events: Subscription,
}

/// Whether `turn` says every one of `words`, which are in lower case.
fn says(turn: &Turn, words: &[String]) -> bool {
    let asking = turn.ask.as_ref();
    let said = [
        Some(turn.asks()),
        Some(&*turn.answer),
        asking.and_then(|asking| asking.title.as_deref()),
        asking.and_then(|asking| asking.note.as_deref()),
        asking.map(|asking| asking.summary.as_str()),
        asking.and_then(|asking| asking.sql.as_deref()),
    ];
    let said: Vec<String> = said.into_iter().flatten().map(str::to_lowercase).collect();
    let has = |word: &String| said.iter().any(|text| text.contains(word.as_str()));
    !words.is_empty() && words.iter().all(has)
}

/// Beside the turn found.
pub(super) fn found_mark(palette: &Palette) -> Div {
    div()
        .absolute()
        .top(px(S4))
        .bottom(px(S4))
        .left_0()
        .w(px(2.))
        .bg(rgb(palette.accent))
}

impl ConverseView {
    /// Opens the bar, `words` in it.
    pub(super) fn look(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant.read(cx).turns.is_empty() {
            return;
        }
        if let Some(looking) = &self.looking {
            looking.field.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        self.open_looking(words, false, cx);
        if let Some(looking) = &self.looking {
            looking.field.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.find_words(cx);
    }

    /// Puts the bar away; whether there was one.
    pub(super) fn stop_looking(&mut self, cx: &mut Context<Self>) -> bool {
        if self.looking.take().is_none() {
            return false;
        }
        // Typing goes back to the question box.
        self.refocus = true;
        cx.notify();
        true
    }

    /// The conversation about to be shown is searched for `words`.
    pub(in crate::shell) fn look_in_next(&mut self, words: &str, cx: &mut Context<Self>) {
        // One that is shown already isn't read again.
        let waits = self.assistant.read(cx).is_opening();
        self.open_looking(words, waits, cx);
        if !waits {
            self.find_words(cx);
        }
    }

    fn open_looking(&mut self, words: &str, waits: bool, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            TextField::new(words, cx)
                .with_icon(Icon::Search)
                .with_placeholder("Find in this conversation")
        });
        let events = cx.subscribe(&field, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => view.find_words(cx),
            FieldEvent::Submit => view.next_found(true, cx),
        });
        self.looking = Some(Looking {
            field,
            found: Vec::new(),
            at: 0,
            waits,
            _events: events,
        });
        cx.notify();
    }

    /// Another conversation is shown: what was looked for in the one
    /// before is put away, unless it was meant for this one.
    pub(super) fn look_again(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(looking) = &mut self.looking else {
            return;
        };
        if !std::mem::take(&mut looking.waits) {
            self.looking = None;
            return;
        }
        // Once this is drawn: finding moves the page.
        cx.defer_in(window, |view, _, cx| view.find_words(cx));
    }

    fn find_words(&mut self, cx: &mut Context<Self>) {
        let Some(looking) = &mut self.looking else {
            return;
        };
        let words = looking.field.read(cx).text().split_whitespace();
        let words: Vec<String> = words.map(str::to_lowercase).collect();
        let turns = self.assistant.read(cx).turns.iter().enumerate();
        looking.found = turns
            .filter(|(_, turn)| says(turn, &words))
            .map(|(at, _)| at)
            .collect();
        // The newest first: what is looked for was seen lately.
        looking.at = looking.found.len().saturating_sub(1);
        self.show_found(cx);
    }

    fn next_found(&mut self, back: bool, cx: &mut Context<Self>) {
        if let Some(looking) = &mut self.looking
            && !looking.found.is_empty()
        {
            let all = looking.found.len();
            let step = if back { all - 1 } else { 1 };
            looking.at = (looking.at + step) % all;
            self.show_found(cx);
        }
    }

    fn show_found(&mut self, cx: &mut Context<Self>) {
        let at = self
            .looking
            .as_ref()
            .and_then(|looking| looking.found.get(looking.at).copied());
        if let Some(turn) = at {
            self.show_turn(turn, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn is_found(&self, turn: usize) -> bool {
        let looking = self.looking.as_ref();
        looking.is_some_and(|looking| looking.found.get(looking.at) == Some(&turn))
    }

    /// Over the turns: what is looked for, which of how many this is.
    pub(super) fn looking_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let looking = self.looking.as_ref()?;
        let palette = theme::palette(cx);
        let typed = !looking.field.read(cx).text().trim().is_empty();
        let said = match looking.found.len() {
            0 if typed && !looking.waits => "Nowhere here".to_owned(),
            0 => String::new(),
            all => format!("{} of {all}", looking.at + 1),
        };
        let step = |id: &'static str, icon, said: &'static str, back: bool| {
            icon_button(id, icon, palette.muted, palette)
                .debug_selector(move || id.to_owned())
                .tooltip(tip(said, None))
                .on_click(cx.listener(move |view, _, _, cx| view.next_found(back, cx)))
        };
        let bar = div()
            .flex()
            .items_center()
            .gap(px(S1))
            // An entity handle is a cheap reference.
            .child(div().flex_1().min_w_0().child(looking.field.clone()))
            .child(
                div()
                    .px(px(S1))
                    .flex_none()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
            .child(
                div()
                    .flex()
                    .gap(px(HAIR))
                    .child(step(
                        "found-before",
                        Icon::ArrowUp,
                        "The one before (↵)",
                        true,
                    ))
                    .child(step("found-after", Icon::ArrowDown, "The one after", false))
                    .child(
                        icon_button("found-close", Icon::Close, palette.muted, palette)
                            .debug_selector(|| "found-close".to_owned())
                            .tooltip(tip("Close", Some("esc")))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.stop_looking(cx);
                            })),
                    ),
            );
        Some(centred(column(READING).py(px(S2)).child(bar)).flex_none())
    }
}
