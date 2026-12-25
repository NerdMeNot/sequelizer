//! "Is amount in cents on production?": a line that doesn't fit this
//! environment, asked about once. What the two servers' statistics say
//! side by side, and two or three answers worked out here; "I'll find
//! out" leaves the line unused and isn't asked again.

use gpui::{
    AnyElement, Context, Div, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px, rgb, rgba,
};
use sequelizer_context::Name;
use sequelizer_context::against::said_instead;
use sequelizer_context::facts::{Facts, Unit};
use sequelizer_context::fits::{self, Choice, Difference, Seen};

use super::data::Known;
use super::fit::Fit;
use crate::assets::Icon;
use crate::theme::size::{ICON_SMALL, PAGE, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow};

const DIALOG: f32 = 560.;
/// The names of what is compared, beside the two environments.
const WHAT: f32 = 142.;

pub(super) enum DiffersEvent {
    /// The line it is about, and what was said.
    Kept(Box<str>, Choice),
    Closed,
}

pub(super) struct Differs {
    focus: FocusHandle,
    key: Box<str>,
    question: SharedString,
    /// Where the line was written, and here.
    places: [SharedString; 2],
    seen: Vec<Seen>,
    why: SharedString,
    answers: Vec<(String, String, Choice)>,
    picked: usize,
    fresh: bool,
}

impl EventEmitter<DiffersEvent> for Differs {}

impl Focusable for Differs {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Differs {
    /// Asks about `difference` of `facts`, on the environment named `here`.
    pub(super) fn new(
        known: &Known,
        facts: &Facts,
        (difference, said): (&Difference, Option<&Choice>),
        here: &str,
        focus: FocusHandle,
    ) -> Self {
        let there = difference
            .written_on
            .and_then(|id| known.compared.names.get(&id))
            .map_or("the others", |name| &**name);
        let answers = fits::answers(difference, facts, there, here);
        // What was said before is picked already.
        let picked = said
            .and_then(|said| answers.iter().position(|(.., choice)| choice == said))
            .unwrap_or(0);
        Self {
            focus,
            key: difference.key.clone(),
            question: fits::question(difference, facts, here).into(),
            places: [there.to_owned().into(), here.to_owned().into()],
            // The dialog outlives this read of what is known.
            seen: difference.seen.clone(),
            why: fits::sentence(&difference.why).into(),
            answers,
            picked,
            fresh: true,
        }
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        self.picked = at.min(self.answers.len().saturating_sub(1));
        cx.notify();
    }

    fn keep(&self, cx: &mut Context<Self>) {
        if let Some((.., choice)) = self.answers.get(self.picked) {
            // The store's job owns what it keeps.
            cx.emit(DiffersEvent::Kept(self.key.clone(), choice.clone()));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(DiffersEvent::Closed),
            "enter" => self.keep(cx),
            "down" => self.pick(self.picked + 1, cx),
            "up" => self.pick(self.picked.saturating_sub(1), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The two environments side by side, or why alone when only this
    /// one's values say it.
    fn compared(&self, palette: &Palette) -> Div {
        if self.seen.is_empty() {
            return div()
                .body()
                .text_color(rgb(palette.muted))
                .child(format!("{}.", self.why));
        }
        let [there, here] = &self.places;
        let row = |what: Div, there: Div, here: Div| {
            div()
                .py(px(S2))
                .flex()
                .gap(px(S2))
                .child(what.w(px(WHAT)).flex_none())
                .child(there.flex_1().min_w_0().truncate())
                .child(here.flex_1().min_w_0().truncate())
        };
        let head = |name: &SharedString| {
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(SharedString::clone(name))
        };
        div()
            .flex()
            .flex_col()
            .child(row(div(), head(there), head(here)))
            .children(self.seen.iter().map(|seen| {
                let value = |text: &str| div().body().medium().tabular().child(text.to_owned());
                row(
                    div().body().text_color(rgb(palette.muted)).child(seen.what),
                    value(&seen.there),
                    value(&seen.here),
                )
                .border_t_1()
                .border_color(rgb(palette.line))
            }))
    }

    fn answer(
        &self,
        at: usize,
        (say, note): (&str, &str),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let on = self.picked == at;
        div()
            .id(("differs-answer", at))
            .debug_selector(move || format!("differs-answer-{at}"))
            .px(px(S4))
            .py(px(S2))
            .flex()
            .flex_col()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(if on { palette.accent } else { palette.border }))
            .bg(rgb(if on { palette.dock } else { palette.work }))
            .cursor_pointer()
            .when(!on, |d| d.hover(|d| d.border_color(rgb(palette.strong))))
            .child(div().body().medium().child(say.to_owned()))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(note.to_owned()),
            )
            .on_click(cx.listener(move |view, _, _, cx| view.pick(at, cx)))
    }

    fn card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let answers = self
            .answers
            .iter()
            .enumerate()
            .map(|(at, (say, note, _))| self.answer(at, (say, note), palette, cx));
        div()
            .id("meaning-differs")
            .occlude()
            .w(px(DIALOG))
            .p(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .title()
                            .child(SharedString::clone(&self.question)),
                    )
                    .child(
                        icon_button("differs-close", Icon::Close, palette.muted, palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DiffersEvent::Closed))),
                    ),
            )
            .child(self.compared(palette))
            .child(
                div()
                    .pt(px(S1))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(answers),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(S1))
                    .child(
                        Button::new("differs-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DiffersEvent::Closed))),
                    )
                    .child(
                        Button::new("differs-keep", "Keep")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "differs-keep".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.keep(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Differs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        if std::mem::take(&mut self.fresh) {
            window.focus(&self.focus, cx);
        }
        div()
            .id("meaning-differs-behind")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(palette.shadow))
            .child(self.card(palette, cx))
    }
}

/// How a column's line fits this environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fits {
    /// Not compared: its mark says who wrote it.
    AsWritten,
    /// Compared with where it was written, and nothing against it.
    Here,
    /// Not used here: which line, and why.
    Not { key: Box<str>, why: String },
    /// A person said it for here alone.
    Own { key: Box<str>, said: String },
    /// A person said what it is here.
    Settled { key: Box<str>, said: String },
}

impl Known {
    /// Whether a person said `column`, marked personal, isn't here.
    pub(super) fn not_personal(&self, name: &Name, column: &str) -> bool {
        let fit = self.compared.fits.get(name);
        fit.is_some_and(|fit| fits::not_personal(&fit.choices, column))
    }
}

impl Fits {
    /// How `column` of `name` fits the environment named `here`.
    pub(super) fn of(known: &Known, name: &Name, column: &str, here: &str) -> Self {
        let Some(fit) = known.compared.fits.get(name) else {
            return Self::compared(known, name, column);
        };
        let own = || fit.differences.iter().filter(|d| *d.column == *column);
        let settled = |d: &Difference| fit.choices.get(&d.key).is_some_and(Choice::settles);
        if let Some(open) = own().find(|d| !settled(d)) {
            return Self::Not {
                key: open.key.clone(),
                why: format!("Not used here: {}", open.why),
            };
        }
        let empty = Facts::default();
        let facts = known.facts.get(name).unwrap_or(&empty);
        let mine = fits::own(&fit.differences, &fit.choices)
            .into_iter()
            .find(|(_, on, _)| **on == *column);
        if let Some((key, _, instead)) = mine {
            return Self::Own {
                key: key.into(),
                said: format!("On {here}: {}", said_instead(facts, key, instead)),
            };
        }
        own().next().map_or_else(
            || Self::compared(known, name, column),
            |d| Self::Settled {
                key: d.key.clone(),
                said: said(facts, fit, d, here),
            },
        )
    }

    fn compared(known: &Known, name: &Name, column: &str) -> Self {
        let compared = &known.compared;
        let both = known
            .ledger
            .mark(name, &format!("means:{column}"))
            .and_then(|mark| mark.environment)
            .filter(|there| Some(*there) != compared.here)
            .is_some_and(|there| {
                let has = |id: i64| {
                    let stats = compared.stats.get(&id).and_then(|t| t.get(name));
                    stats.is_some_and(|s| s.contains_key(column))
                };
                has(there) && compared.here.is_some_and(has)
            });
        if both { Self::Here } else { Self::AsWritten }
    }

    /// The line it asks about when its mark is pressed.
    pub(super) fn asks(&self) -> Option<&str> {
        match self {
            Self::Not { key, .. } | Self::Settled { key, .. } => Some(key),
            Self::AsWritten | Self::Here | Self::Own { .. } => None,
        }
    }

    /// What is said under the line.
    pub(super) fn note(&self) -> Option<&str> {
        match self {
            Self::Not { why, .. } => Some(why),
            Self::Settled { said, .. } | Self::Own { said, .. } => Some(said),
            Self::AsWritten | Self::Here => None,
        }
    }

    /// Its mark, where that isn't who wrote it.
    pub(super) fn mark(&self, palette: &Palette) -> Option<Div> {
        let (which, words) = match self {
            Self::AsWritten => return None,
            Self::Here => (Icon::Check, "Fits here"),
            Self::Not { .. } => (Icon::Scales, "Not used here"),
            Self::Settled { .. } | Self::Own { .. } => (Icon::Check, "You, for here"),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .small()
                .text_color(rgb(palette.muted))
                .child(icon(which, ICON_SMALL, palette.muted))
                .child(words),
        )
    }
}

/// What a person said of a line that differs: "On production: in cents".
fn said(facts: &Facts, fit: &Fit, difference: &Difference, here: &str) -> String {
    match fit.choices.get(&difference.key) {
        Some(Choice::Here(instead)) => instead.columns.first().and_then(|c| c.unit).map_or_else(
            || match said_instead(facts, &difference.key, instead) {
                said if said.is_empty() => format!("Not used on {here}"),
                said => format!("On {here}: {said}"),
            },
            |unit| match unit {
                Unit::Money => format!("On {here}: in whole amounts"),
                unit => format!("On {here}: in {}", unit.key()),
            },
        ),
        _ => format!("The same on {here}"),
    }
}

/// "Different here", in amber.
pub(super) fn tag(palette: &Palette) -> Div {
    div()
        .flex_none()
        .px(px(S2))
        .py(px(1.))
        .rounded(px(RADIUS_SMALL))
        .bg(rgba((palette.warning << 8) | 0x24))
        .caption()
        .text_color(rgb(palette.warning))
        .child("Different here")
}
