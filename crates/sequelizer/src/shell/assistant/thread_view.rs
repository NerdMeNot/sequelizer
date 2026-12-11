//! The assistant's thread as a tab (the `AskThread` board): the whole
//! conversation, each statement the AI ran shown whole, a reply box, and
//! beside it what this thread is: connection, model, what was sent, the
//! tools it used, the cost, where it is kept, and Recent threads.
//!
//! It draws the panel's own `Assistant`: asking here asks there.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, ScrollHandle, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::Personal;

use super::view::turn_view;
use super::writes::WriteStage;
use super::{Assistant, Rules, Trace};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::units;

/// The facts column's width.
const FACTS: f32 = 300.;
/// The conversation's widest, so lines stay readable on a wide window.
const READING: f32 = 760.;

pub enum ThreadEvent {
    /// Back to the side panel: the shell closes the tab and opens it.
    Back,
}

pub struct ThreadView {
    assistant: Entity<Assistant>,
    appearance: Appearance,
    reply: Entity<TextField>,
    scroll: ScrollHandle,
    _assistant: Subscription,
    _reply: Subscription,
}

impl EventEmitter<ThreadEvent> for ThreadView {}

impl ThreadView {
    pub fn new(
        assistant: Entity<Assistant>,
        appearance: Appearance,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reply = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("Reply…")
                .with_appearance(appearance)
        });
        let replies = cx.subscribe_in(&reply, window, |view, _, event: &FieldEvent, _, cx| {
            if matches!(event, FieldEvent::Submit) {
                view.send(cx);
            }
        });
        let observed = cx.observe(&assistant, |view, _, cx| {
            view.scroll.scroll_to_bottom();
            cx.notify();
        });
        Self {
            assistant,
            appearance,
            reply,
            scroll: ScrollHandle::new(),
            _assistant: observed,
            _reply: replies,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.reply
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Asks what the reply box holds, in the panel's conversation.
    fn send(&self, cx: &mut Context<Self>) {
        let question: Box<str> = self.reply.read(cx).text().trim().into();
        if question.is_empty() {
            return;
        }
        let asked = self
            .assistant
            .update(cx, |assistant, cx| assistant.ask(&question, cx));
        if asked {
            self.reply.update(cx, |field, cx| field.set_text("", cx));
        }
    }

    fn header(assistant: &Assistant, palette: &Palette, cx: &Context<Self>) -> Div {
        let title = assistant
            .turns
            .first()
            .map_or("New thread", |turn| &*turn.question);
        let place = assistant.place.as_ref().map_or_else(String::new, |place| {
            format!("Thread · {} · {}", place.label, place.database)
        });
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(S3))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().caption().text_color(rgb(palette.muted)).child(place))
                    .child(div().title().child(title.to_owned())),
            )
            .child(
                Button::new("thread-back", "Back to side panel")
                    .kind(Kind::Quiet)
                    .icon(Icon::Sidebar)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ThreadEvent::Back))),
            )
    }

    fn facts(assistant: &Assistant, palette: &Palette, cx: &Context<Self>) -> Div {
        let rules = assistant.rules.as_ref();
        let place = assistant.place.as_ref();
        let model = rules
            .and_then(|rules| rules.model.as_deref())
            .map_or("No model set up", |model| {
                model.split_once('/').map_or(model, |(_, name)| name)
            });
        let as_who = rules
            .and_then(|rules| rules.login.as_ref())
            .map_or("your login", |login| &*login.role);
        let fact = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().caption().text_color(rgb(palette.muted)).child(label))
                .child(div().small().child(value))
        };
        div()
            .w(px(FACTS))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S4))
            .border_l_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.dock))
            .child(div().semibold().child("This thread"))
            .child(fact(
                "Connection",
                place.map_or_else(String::new, |place| {
                    format!("{} · {} · as {as_who}", place.label, place.database)
                }),
            ))
            .child(fact("Model", model.to_owned()))
            .child(fact("Data sent", rules.map_or_else(String::new, sent_said)))
            .child(fact("Tools", tools_said(assistant)))
            .child(fact("Cost", cost_said(assistant)))
            .child(fact(
                "Where this goes",
                if assistant.thread().is_some() {
                    "Kept on this Mac in Sequelizer's own file: the questions, the statements the AI ran and its answers, never the rows it saw. Reopen it from Recent threads."
                } else {
                    "Kept on this Mac once its first answer comes."
                }
                .to_owned(),
            ))
            .child(Self::recent(assistant, palette, cx))
    }

    fn recent(assistant: &Assistant, palette: &Palette, cx: &Context<Self>) -> Div {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let shown = assistant.thread();
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Recent threads"),
                    )
                    .child(
                        Button::new("thread-new", "New thread")
                            .kind(Kind::Quiet)
                            .icon(Icon::Plus)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.assistant.update(cx, Assistant::forget);
                            })),
                    ),
            )
            .when(assistant.recent().is_empty(), |list| {
                list.child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("None yet on this database."),
                )
            })
            .children(assistant.recent().iter().map(|thread| {
                let id = thread.id;
                let when = thread
                    .started_at
                    .duration_since(UNIX_EPOCH)
                    .map_or_else(|_| String::new(), |at| units::ago(now, at.as_secs()));
                let questions = match thread.turns {
                    1 => "1 question".to_owned(),
                    n => format!("{n} questions"),
                };
                div()
                    .id(("recent-thread", usize::try_from(id).unwrap_or(usize::MAX)))
                    .px(px(S2))
                    .py(px(S1))
                    .rounded(px(RADIUS))
                    .when(shown == Some(id), |row| row.bg(rgb(palette.chip)))
                    .hover(|row| row.bg(rgb(palette.hover)))
                    .cursor_pointer()
                    .child(div().small().truncate().child(thread.title.to_string()))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(format!("{questions} · {when}")),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.assistant
                            .update(cx, |assistant, cx| assistant.open_thread(id, cx));
                    }))
            }))
    }
}

/// What this connection sends with a question.
fn sent_said(rules: &Rules) -> String {
    let privacy = &rules.privacy;
    let text = if privacy.query_text {
        "the catalog and your query text"
    } else {
        "the catalog only, never query text"
    };
    let rows = match (rules.reads(), privacy.personal) {
        (None, _) => "No rows.".to_owned(),
        (Some(reads), Personal::Sent) => format!("Up to {} rows a query.", reads.rows),
        (Some(reads), Personal::Redacted) => {
            format!(
                "Up to {} rows a query, personal columns redacted.",
                reads.rows
            )
        }
        (Some(reads), Personal::Never) => {
            format!(
                "Up to {} rows a query, personal columns left out.",
                reads.rows
            )
        }
    };
    let mut said = String::from("Schema facts: ");
    said.push_str(text);
    said.push_str(". ");
    said.push_str(&rows);
    said
}

/// How many tools the thread's turns used, and writes the person approved.
fn tools_said(assistant: &Assistant) -> String {
    let (looked, ran) = assistant.turns.iter().flat_map(|turn| &turn.trace).fold(
        (0_usize, 0_usize),
        |(looked, ran), trace| match trace {
            Trace::Looked { .. } => (looked + 1, ran),
            Trace::Ran { .. } if trace.ran() => (looked, ran + 1),
            Trace::Remembered { .. } | Trace::Ran { .. } => (looked, ran),
        },
    );
    let approved = assistant
        .turns
        .iter()
        .flat_map(|turn| &turn.writes)
        .filter(|(_, stage)| matches!(stage, WriteStage::Ran { .. }))
        .count();
    let count = |n: usize, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let approved = if approved > 0 {
        format!(" · {approved} approved by you")
    } else {
        String::new()
    };
    format!(
        "{} · {} run{approved}",
        count(looked, "catalog look", "catalog looks"),
        count(ran, "statement", "statements")
    )
}

fn cost_said(assistant: &Assistant) -> String {
    let (tokens, cost) = assistant
        .turns
        .iter()
        .fold((0_u64, None), |(tokens, cost), turn| {
            let spend = &turn.spend;
            let tokens = tokens
                .saturating_add(spend.input_tokens.unwrap_or(0))
                .saturating_add(spend.output_tokens.unwrap_or(0));
            let cost = match (cost, spend.cost_usd) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
            (tokens, cost)
        });
    match cost {
        Some(cost) => format!("{} tokens · about ${cost:.2}", units::compact(tokens)),
        None => format!("{} tokens", units::compact(tokens)),
    }
}

impl Focusable for ThreadView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.reply.read(cx).focus_handle(cx)
    }
}

impl Render for ThreadView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let assistant = self.assistant.read(cx);
        let this = self.assistant.downgrade();
        let turns = assistant
            .turns
            .iter()
            .enumerate()
            .map(|(index, turn)| turn_view(assistant, &this, index, turn, palette, true));
        let waiting = assistant.answering.is_some();
        div()
            .size_full()
            .flex()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("thread-turns")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(
                                div()
                                    .max_w(px(READING))
                                    .mx_auto()
                                    .p(px(S4))
                                    .flex()
                                    .flex_col()
                                    .gap(px(S4))
                                    .child(Self::header(assistant, palette, cx))
                                    .children(turns),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .border_t_1()
                            .border_color(rgb(palette.border))
                            .child(
                                div()
                                    .max_w(px(READING))
                                    .mx_auto()
                                    .px(px(S4))
                                    .py(px(S2))
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .child(div().flex_1().child(self.reply.clone()))
                                    .child(
                                        Button::new("thread-reply", "Reply")
                                            .kind(Kind::Primary)
                                            .small()
                                            .disabled(waiting)
                                            .render(palette)
                                            .on_click(cx.listener(|view, _, _, cx| view.send(cx))),
                                    ),
                            ),
                    ),
            )
            .child(Self::facts(assistant, palette, cx))
    }
}
