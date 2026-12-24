//! "3 things only you would know": one question at a time over the page,
//! the model's best guess picked already, so agreeing is one press. Each
//! answer is kept as it is given; closing keeps the rest for later, and
//! "I don't know" is never asked again. In a conversation the choices
//! stand side by side in place, and a press answers.

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb,
    rgba,
};
use sequelizer_context::facts::Ask;

use super::data::Answer;
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon_button, popover_shadow};

const DIALOG: f32 = 520.;

pub(in crate::shell) enum AskingEvent {
    Answered(Box<Ask>, Answer),
    Closed,
}

pub(in crate::shell) struct Asking {
    appearance: Appearance,
    focus: FocusHandle,
    asks: Vec<Ask>,
    at: usize,
    /// The choice picked; one past the last is the person's own words.
    picked: usize,
    own: Entity<TextField>,
    /// Focus goes to the dialog, or the field, at the next draw.
    refocus: bool,
    /// Drawn in a conversation, not over the page.
    inline: bool,
    _events: Subscription,
}

impl EventEmitter<AskingEvent> for Asking {}

impl Focusable for Asking {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Asking {
    pub(super) fn new(asks: Vec<Ask>, appearance: Appearance, cx: &mut Context<Self>) -> Self {
        let own = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("In your own words")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&own, |view, _, event, cx| match event {
            FieldEvent::Submit => view.next(cx),
            FieldEvent::Changed => cx.notify(),
        });
        Self {
            appearance,
            focus: cx.focus_handle(),
            asks,
            at: 0,
            picked: 0,
            own,
            refocus: true,
            inline: false,
            _events: events,
        }
    }

    /// Drawn in place, in a conversation.
    pub(super) const fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    pub(in crate::shell) fn set_appearance(
        &mut self,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        self.own
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        self.picked = at;
        self.refocus = true;
        cx.notify();
    }

    /// The answer as picked; `None` while the person's own words are
    /// still to be typed.
    fn answer(&self, cx: &gpui::App) -> Option<Answer> {
        let ask = self.asks.get(self.at)?;
        if self.picked < ask.choices.len() {
            return Some(Answer::Chose(self.picked));
        }
        let words = self.own.read(cx).text().trim();
        (!words.is_empty()).then(|| Answer::Said(words.into()))
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        if let Some(answer) = self.answer(cx) {
            self.give(answer, cx);
        }
    }

    fn give(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if let Some(ask) = self.asks.get(self.at) {
            // The page's own copy, for the store.
            cx.emit(AskingEvent::Answered(Box::new(ask.clone()), answer));
        }
        self.at += 1;
        self.own.update(cx, |field, cx| field.set_text("", cx));
        self.pick(0, cx);
        if self.at >= self.asks.len() {
            cx.emit(AskingEvent::Closed);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let last = self.asks.get(self.at).map_or(0, |ask| ask.choices.len());
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(AskingEvent::Closed),
            "enter" => self.next(cx),
            "down" => self.pick((self.picked + 1).min(last), cx),
            "up" => self.pick(self.picked.saturating_sub(1), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn choice(
        &self,
        at: usize,
        (say, note): (SharedString, &'static str),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let on = self.picked == at;
        div()
            .id(("meaning-choice", at))
            .debug_selector(move || format!("meaning-choice-{at}"))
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
            .child(div().body().medium().child(say))
            .child(div().small().text_color(rgb(palette.muted)).child(note))
            .on_click(cx.listener(move |view, _, _, cx| view.pick(at, cx)))
    }

    fn card(&self, ask: &Ask, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let own = ask.choices.len();
        let choices = ask.choices.iter().enumerate().map(|(at, choice)| {
            let note = match (at, &choice.keep) {
                (0, _) => "Its best guess",
                (_, Some(_)) => "Left out of every answer",
                (_, None) => "Answers will know it",
            };
            self.choice(at, (choice.say.to_string().into(), note), palette, cx)
        });
        let last = self.at + 1 >= self.asks.len();
        div()
            .id("meaning-asking")
            .occlude()
            .w(px(DIALOG))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(S2))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(format!("{} of {}", self.at + 1, self.asks.len())),
                    )
                    .child(
                        icon_button("meaning-ask-close", Icon::Close, palette.muted, palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(AskingEvent::Closed))),
                    ),
            )
            .child(div().title().child(SharedString::from(ask.ask.to_string())))
            .children(ask.why.as_ref().map(|why| {
                div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(SharedString::from(why.to_string()))
            }))
            .child(
                div()
                    .pt(px(S2))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(choices)
                    .child(
                        self.choice(
                            own,
                            ("Something else…".into(), "Say it in your own words"),
                            palette,
                            cx,
                        )
                        .when(self.picked == own, |d| {
                            // Entity handles are cheap references.
                            d.child(div().pt(px(S2)).child(self.own.clone()))
                        }),
                    ),
            )
            .child(
                div()
                    .pt(px(S3))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(S1))
                    .child(
                        Button::new("meaning-dont-know", "I don't know")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.give(Answer::DontKnow, cx);
                            })),
                    )
                    .child(
                        Button::new("meaning-next", if last { "Done" } else { "Next" })
                            .kind(Kind::Primary)
                            .disabled(self.answer(cx).is_none())
                            .render(palette)
                            .debug_selector(|| "meaning-next".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.next(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Asking {
    /// The question in a conversation, its answers side by side.
    fn in_place(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let Some(ask) = self.asks.get(self.at) else {
            return div()
                .text_color(rgb(palette.muted))
                .child("That was all. Answers use it from now on.")
                .into_any_element();
        };
        let own = ask.choices.len();
        let press = |at: usize, say: SharedString, note: &'static str| {
            div()
                .id(("asking-choice", at))
                .debug_selector(move || format!("asking-choice-{at}"))
                .flex_1()
                .min_w_0()
                .px(px(S3))
                .py(px(S2 + 2.))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .cursor_pointer()
                .map(|d| {
                    if at == self.picked {
                        d.border_color(rgb(palette.accent)).bg(rgb(palette.dock))
                    } else {
                        let strong = palette.strong;
                        d.border_color(rgb(palette.border))
                            .hover(move |d| d.border_color(rgb(strong)))
                    }
                })
                .child(div().body().medium().child(say))
                .child(div().small().text_color(rgb(palette.muted)).child(note))
        };
        let choices = ask.choices.iter().enumerate().map(|(at, choice)| {
            let note = if at == 0 { "My guess" } else { "" };
            press(at, choice.say.to_string().into(), note)
                .on_click(cx.listener(move |view, _, _, cx| view.give(Answer::Chose(at), cx)))
        });
        let typed = self.picked == own;
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .child(
                        div()
                            .text_color(rgb(palette.muted))
                            .child(asked_of(self.at, self.asks.len())),
                    )
                    .child(
                        div()
                            .semibold()
                            .child(SharedString::from(ask.ask.to_string())),
                    )
                    .children(ask.why.as_ref().map(|why| {
                        div()
                            .text_color(rgb(palette.muted))
                            .child(SharedString::from(why.to_string()))
                    })),
            )
            .child(
                div().flex().gap(px(S2)).children(choices).child(
                    press(own, "Something else…".into(), "")
                        .on_click(cx.listener(move |view, _, _, cx| view.pick(own, cx))),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    // Entity handles are cheap references.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(typed, |d| d.child(self.own.clone())),
                    )
                    .when(typed, |d| {
                        d.child(
                            Button::new("asking-keep", "Keep")
                                .kind(Kind::Primary)
                                .disabled(self.answer(cx).is_none())
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.next(cx))),
                        )
                    })
                    .child(
                        Button::new("asking-dont-know", "I don't know")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.give(Answer::DontKnow, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// What comes before the question at `at` of `all`.
fn asked_of(at: usize, all: usize) -> String {
    match (at, all) {
        (0, 1) => "One thing only you would know:".to_owned(),
        (0, all) => {
            const WORDS: [&str; 4] = ["Two", "Three", "Four", "Five"];
            let many = all
                .checked_sub(2)
                .and_then(|n| WORDS.get(n))
                .map_or_else(|| all.to_string(), ToString::to_string);
            format!("{many} things only you would know. The first:")
        }
        (at, all) if at + 1 == all => "And the last:".to_owned(),
        _ => "Next:".to_owned(),
    }
}

impl Render for Asking {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let own = self
            .asks
            .get(self.at)
            .is_some_and(|ask| self.picked == ask.choices.len());
        if self.inline {
            // Only the person's own words take the keyboard.
            if std::mem::take(&mut self.refocus) && own {
                let focus = self.own.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            return self.in_place(palette, cx);
        }
        if std::mem::take(&mut self.refocus) {
            let focus = if own {
                self.own.read(cx).focus_handle(cx)
            } else {
                self.focus.clone()
            };
            window.focus(&focus, cx);
        }
        div()
            .id("meaning-ask-behind")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(palette.shadow))
            .children(
                self.asks
                    .get(self.at)
                    .map(|ask| self.card(ask, palette, cx)),
            )
            .into_any_element()
    }
}
