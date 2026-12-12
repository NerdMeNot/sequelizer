//! The assistant's thread as a tab (the `AskThread` board): the whole
//! conversation, each statement the AI ran shown whole, a reply box, and
//! beside it what this thread is: connection, model, what was sent, the
//! tools it used, the cost, where it is kept, and Recent threads.
//!
//! It draws the panel's own `Assistant`: asking here asks there.

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FollowMode, IntoElement,
    ListAlignment, ListState, ParentElement, Render, Styled, Subscription, Window, div, prelude::*,
    px, rgb,
};
use sequelizer_engine::Personal;

use super::view::{composer_card, send_disc, turn_view};
use super::writes::WriteStage;
use super::{Assistant, AssistantEvent, Rules, Trace};
use crate::assets::Icon;
use crate::field::FieldEvent;
use crate::textarea::TextArea;
use crate::theme::size::{S1, S2, S3, S4};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::units;

/// The facts column's width.
const FACTS: f32 = 300.;
/// The conversation's column: centred, wide enough for a table and a
/// query, narrow enough that a line of prose reads in one sweep.
const READING: f32 = 720.;

pub enum ThreadEvent {
    /// Back to the side panel: the shell closes the tab and opens it.
    Back,
}

pub struct ThreadView {
    assistant: Entity<Assistant>,
    appearance: Appearance,
    reply: Entity<TextArea>,
    /// The header, then the turns: drawn only where in view, following the
    /// newest words while the person is at the end.
    list: ListState,
    following: bool,
    /// The first and newest turns' ids when last drawn: another thread
    /// opened in its place is measured afresh, another version of the
    /// newest turn again.
    first: Option<u64>,
    newest: Option<u64>,
    _assistant: Subscription,
    _reply: Subscription,
    _edits: Subscription,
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
            TextArea::new("", cx)
                .with_placeholder("Reply…")
                .with_appearance(appearance)
        });
        let replies = cx.subscribe_in(&reply, window, |view, _, event: &FieldEvent, _, cx| {
            if matches!(event, FieldEvent::Submit) {
                view.send(cx);
            }
        });
        let observed = cx.observe(&assistant, |_, _, cx| cx.notify());
        // Edit on the newest question puts it in this tab's reply box too.
        let edits = cx.subscribe(&assistant, |view, _, event: &AssistantEvent, cx| {
            if let AssistantEvent::Edit(question) = event {
                view.reply
                    .update(cx, |field, cx| field.set_text(question, cx));
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        list.set_follow_mode(FollowMode::Tail);
        let this = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            let following = event.is_following_tail;
            this.update(cx, |view, cx| {
                if view.following != following {
                    view.following = following;
                    cx.notify();
                }
            })
            .ok();
        });
        Self {
            assistant,
            appearance,
            reply,
            list,
            following: true,
            first: None,
            newest: None,
            _assistant: observed,
            _reply: replies,
            _edits: edits,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.reply
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Asks what the reply box holds, in the panel's conversation.
    fn send(&mut self, cx: &mut Context<Self>) {
        let question: Box<str> = self.reply.read(cx).text().trim().into();
        if question.is_empty() {
            return;
        }
        let asked = self.assistant.update(cx, |assistant, cx| {
            if assistant.editing() {
                assistant.retry(Some(&question), cx);
                true
            } else {
                assistant.ask(&question, cx)
            }
        });
        if asked {
            self.reply.update(cx, |field, cx| field.set_text("", cx));
            self.follow(cx);
        }
    }

    fn header(assistant: &Assistant, palette: &Palette, cx: &Context<Self>) -> Div {
        let title = assistant
            .turns
            .first()
            .map_or("New conversation", |turn| &*turn.question);
        let place = assistant.place.as_ref().map_or_else(String::new, |place| {
            format!("Conversation · {} · {}", place.label, place.database)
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

    fn facts(assistant: &Assistant, palette: &Palette) -> Div {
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
            .child(div().semibold().child("This conversation"))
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
                    "Kept on this Mac in Sequelizer's own file: the questions, the statements the AI ran and its answers, never the rows it saw. Reopen it from Conversations on the rail."
                } else {
                    "Kept on this Mac once its first answer comes."
                }
                .to_owned(),
            ))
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
        Some(cost) if cost < 0.01 => format!("{} tokens · under $0.01", units::compact(tokens)),
        Some(cost) => format!("{} tokens · about ${cost:.2}", units::compact(tokens)),
        None => format!("{} tokens", units::compact(tokens)),
    }
}

impl Focusable for ThreadView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.reply.read(cx).focus_handle(cx)
    }
}

impl ThreadView {
    /// Back to the newest words, following them again.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.following = true;
        cx.notify();
    }

    /// The header and the turns, each in the centred column.
    fn conversation(&self, cx: &Context<Self>) -> impl IntoElement {
        gpui::list(
            self.list.clone(),
            cx.processor(|view, index: usize, _, cx| {
                let palette = view.appearance.palette();
                let assistant = view.assistant.read(cx);
                let this = view.assistant.downgrade();
                let runnable = assistant.may_run(cx);
                let last = assistant.turns.len();
                let row = match index.checked_sub(1) {
                    None => Some(Self::header(assistant, palette, cx)),
                    Some(at) => assistant
                        .turns
                        .get(at)
                        .map(|turn| turn_view(assistant, &this, at, turn, palette, true, runnable)),
                };
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(READING))
                            .px(px(S4))
                            .pt(px(if index == 0 { S4 } else { 0. }))
                            .pb(px(if index == last { S4 } else { 32. }))
                            .children(row),
                    )
                    .into_any_element()
            }),
        )
        .size_full()
    }

    /// The reply box, the panel's card in the centred column.
    fn composer(&self, window: &Window, cx: &Context<Self>) -> Div {
        let palette = self.appearance.palette();
        let assistant = self.assistant.read(cx);
        let typed = !self.reply.read(cx).text().trim().is_empty();
        let stop = assistant.busy() && !typed;
        let focused = self.reply.read(cx).focus_handle(cx).is_focused(window);
        let button = send_disc("thread-send", (typed, stop), palette, self.appearance).on_click(
            cx.listener(move |view, _, _, cx| {
                if stop {
                    view.assistant.update(cx, Assistant::stop);
                } else {
                    view.send(cx);
                }
            }),
        );
        div().flex_none().flex().justify_center().child(
            div()
                .w_full()
                .max_w(px(READING))
                .px(px(S4))
                .pt(px(S2))
                .pb(px(S4))
                .flex()
                .flex_col()
                .gap(px(S1 + 2.))
                .when(assistant.editing(), |d| {
                    d.child(super::again::editing_line(
                        &self.assistant.downgrade(),
                        palette,
                    ))
                })
                .children(super::again::continuing_line(
                    assistant,
                    &self.assistant.downgrade(),
                    palette,
                ))
                .child(composer_card(
                    self.reply.clone(),
                    (
                        assistant.scope_label("thread-scope"),
                        assistant.model_name(),
                    ),
                    button,
                    focused,
                    palette,
                )),
        )
    }

    /// A round button over the conversation's foot while scrolled up.
    fn jump(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let hover = palette.hover;
        div()
            .absolute()
            .bottom(px(S3))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("thread-jump")
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .shadow_md()
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(hover)))
                    .child(crate::ui::icon(
                        Icon::ArrowDown,
                        crate::theme::size::ICON_SMALL,
                        palette.work_text,
                    ))
                    .on_click(cx.listener(|view, _, _, cx| view.follow(cx))),
            )
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        // The panel is hidden while the thread is a tab: the arriving
        // words are drawn from here.
        if self.assistant.update(cx, |assistant, _| assistant.reveal()) {
            window.request_animation_frame();
        }
        let assistant = self.assistant.read(cx);
        let first = assistant.turns.first().map(|turn| turn.id);
        let rows = assistant.turns.len() + 1;
        let newest = assistant.turns.last().map(|turn| turn.id);
        if first == self.first {
            super::sync_rows(&self.list, rows, (newest, &mut self.newest));
        } else {
            self.first = first;
            self.newest = newest;
            self.list.reset(rows);
        }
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
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .child(self.conversation(cx))
                            .when(!self.following, |d| d.child(self.jump(cx))),
                    )
                    .child(self.composer(window, cx)),
            )
            .child(Self::facts(self.assistant.read(cx), palette))
    }
}
