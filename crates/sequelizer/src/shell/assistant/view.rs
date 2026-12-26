//! How the assistant panel draws: one anatomy on every screen. Header and
//! promise, the "Looking at" tray, the turns (or questions to start from),
//! then the scope, the composer and the read-only limits.

use gpui::{
    ClipboardItem, Context, Div, IntoElement, ParentElement, Render, SharedString, Styled,
    WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Part;
use sequelizer_engine::{AiAccess, Dialect, Running};
use sequelizer_store::Whose;

use super::describe::view::{against_view, described_view, told_view};
use super::steps::{opened, trouble_strip, worked};
use super::writes::{WriteStage, rows_said};
use super::{
    Assistant, AssistantEvent, Chip, Decision, Going, Rules, State, Trace, Turn, starters,
};
use crate::assets::Icon;
use crate::settings::Page;
use crate::sideways::across;
use crate::theme::size::{
    HAIR, ICON, ICON_SMALL, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, TABS, TIGHT,
};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, icon_button, tip};
use crate::{markdown, units};
use sequelizer_engine::result::Limits;

/// The panel's width: room for a sentence and a short query side by side
/// with the work, never more than a third of a laptop's window.
pub const DOCK: f32 = 380.;

/// The longest a tray item is shown; the whole of it is sent.
const CHIP_CHARS: usize = 44;

/// The room between one turn and the next.
const TURN_GAP: f32 = 28.;

/// Earlier conversations listed under the starters.
const EARLIER: usize = 5;

impl Render for Assistant {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        // Words that arrived are drawn a share a frame until they catch up;
        // frames are asked for only while some wait.
        if self.reveal() {
            window.request_animation_frame();
        }
        self.sync_list();
        let turns = self.turns_view(palette, cx);
        div()
            .w(px(DOCK))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.dock))
            .text_color(rgb(palette.dock_text))
            .capture_key_down(cx.listener(|assistant, event, _, cx| {
                assistant.esc_offers(event, cx);
            }))
            .on_key_down(cx.listener(|assistant, event: &gpui::KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.key == "enter" && keys.modifiers.platform && super::ask::ready(assistant) {
                    assistant.run_asked(cx);
                    cx.stop_propagation();
                }
            }))
            .border_l_1()
            .border_color(rgb(palette.border))
            .body()
            .child(self.header(palette, cx))
            .child(self.tray_view(palette, cx))
            .child(turns)
            .child(self.footer(palette, window, cx))
    }
}

impl Assistant {
    /// The conversation: the questions to start from before the first
    /// turn; then the turns, in a list that draws only those in view.
    fn turns_view(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let area = div().flex_1().min_h_0().relative();
        if self.turns.is_empty() {
            let shown = div()
                .id("assistant-starters")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .p(px(S3));
            return area.child(match self.unset() {
                Some(unset) => shown.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(S3))
                        .child(unset.said())
                        .child(unset.button(Kind::Primary, palette)),
                ),
                None => shown.child(self.starters(palette, cx)),
            });
        }
        let count = self.turns.len();
        area.child(
            gpui::list(
                self.list.clone(),
                cx.processor(move |assistant, index: usize, _, cx| {
                    let palette = theme::palette(cx);
                    let runnable = assistant.may_run(cx);
                    let this = cx.entity().downgrade();
                    let turn = assistant.turns.get(index);
                    div()
                        .px(px(S3))
                        .pt(px(if index == 0 { S3 } else { 0. }))
                        .pb(px(if index + 1 == count { S3 } else { TURN_GAP }))
                        .children(turn.map(|turn| {
                            turn_view(assistant, &this, index, turn, palette, false, runnable)
                        }))
                        .into_any_element()
                }),
            )
            .size_full(),
        )
        .when(!self.following, |d| {
            d.child(Self::jump_to_latest(palette, cx))
        })
    }

    /// A round button over the conversation's foot, while the person is
    /// scrolled up: back to the newest words.
    fn jump_to_latest(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .bottom(px(S3))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(super::ask::view::enter(
                "jump-latest",
                div().child(
                    div()
                        .id("assistant-jump")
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
                        .hover(|d| d.bg(rgb(palette.hover)))
                        .tooltip(tip("Jump to the newest", None))
                        .child(icon(Icon::ArrowDown, ICON_SMALL, palette.work_text))
                        .on_click(cx.listener(|assistant, _, _, cx| assistant.follow(cx))),
                ),
            ))
    }

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        // What it may do here, in a few words: the footer says the rest.
        let does = match self.rules.as_ref() {
            Some(rules) if rules.access == AiAccess::DraftWrites && rules.runs() => {
                "Reads and explains. Writes wait for you."
            }
            Some(rules) if !rules.runs() => "Explains and writes SQL. Runs nothing.",
            _ => "Reads and explains. Never writes.",
        };
        div()
            .h(px(TABS + S2))
            .flex_none()
            .px(px(S3))
            .flex()
            .items_center()
            .gap(px(S2))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(icon(Icon::Sparkle, ICON, palette.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().semibold().child("Assistant"))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .truncate()
                            .child(does),
                    ),
            )
            .child(
                icon_button("assistant-expand", Icon::Sidebar, palette.muted, palette)
                    .tooltip(tip("Open it in Converse", None))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::Expand))),
            )
            .child(
                icon_button("assistant-new", Icon::Plus, palette.muted, palette)
                    .tooltip(tip("New conversation", None))
                    .on_click(cx.listener(|assistant, _, _, cx| assistant.forget(cx))),
            )
            .child(
                icon_button("assistant-close", Icon::Close, palette.muted, palette)
                    .tooltip(tip("Hide the assistant", None))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::Close))),
            )
    }

    /// What the person is looking at: sent with the question, each item
    /// removable. Query text the connection never sends is shown as not sent.
    fn tray_view(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let query_text = self
            .rules
            .as_ref()
            .is_none_or(|rules| rules.privacy.query_text);
        let shown: Vec<&Chip> = self
            .tray
            .iter()
            .filter(|chip| !self.removed.contains(&chip.label))
            .collect();
        div()
            .flex_none()
            .px(px(S3))
            .py(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Looking at · sent with your question"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(S1))
                    .when(shown.is_empty(), |d| {
                        d.child(
                            div()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("The catalog only"),
                        )
                    })
                    .children(shown.into_iter().map(|chip| {
                        let sent = !chip.sql || query_text;
                        let label = chip.label;
                        div()
                            .id(label)
                            .max_w_full()
                            .h(px(22.))
                            .pl(px(S2))
                            .pr(px(HAIR))
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .rounded(px(RADIUS_SMALL))
                            .bg(rgb(palette.chip))
                            .small()
                            .child(div().text_color(rgb(palette.muted)).child(label))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .when(chip.sql, Type::mono)
                                    .when(!sent, |d| {
                                        d.line_through().text_color(rgb(palette.muted))
                                    })
                                    .child(short(if chip.sql {
                                        &chip.text
                                    } else {
                                        self.dialect().said(&chip.text)
                                    })),
                            )
                            .when(!sent, |d| {
                                d.child(
                                    div()
                                        .caption()
                                        .text_color(rgb(palette.muted))
                                        .child("not sent"),
                                )
                            })
                            .child(
                                div()
                                    .id((label, 1_usize))
                                    .size(px(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(RADIUS_SMALL))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(palette.hover)))
                                    .child(icon(Icon::Close, ICON_SMALL, palette.muted))
                                    .on_click(cx.listener(move |assistant, _, _, cx| {
                                        assistant.removed.push(label);
                                        cx.notify();
                                    })),
                            )
                    })),
            )
    }

    /// Before anything is asked: questions that fit this screen.
    fn starters(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Good questions on this screen"),
            )
            .children(
                starters(&self.tray, self.dialect())
                    .into_iter()
                    .enumerate()
                    .map(|(index, question)| {
                        let asked = question.clone();
                        div()
                            .id(("starter", index))
                            .px(px(S3))
                            .py(px(S2))
                            .rounded(px(RADIUS))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .bg(rgb(palette.work))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .child(question)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(AssistantEvent::Ask(asked.as_ref().into()));
                            }))
                    }),
            )
            .children(self.noticed().map(|(table, note)| {
                div()
                    .mt(px(S2))
                    .p(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .rounded(px(RADIUS))
                    .bg(rgb(palette.chip))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(icon(Icon::Bookmark, ICON_SMALL, palette.accent))
                            .child(format!("Noticed from memory · {table}")),
                    )
                    .child(div().small().child(note.to_owned()))
            }))
            .child(self.earlier(palette, cx))
    }

    /// Conversations kept on this database, newest first, to go back to
    /// one; the thread tab lists them all.
    fn earlier(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let recent = self.recent();
        div()
            .mt(px(S4))
            .flex()
            .flex_col()
            .gap(px(S1))
            .when(!recent.is_empty(), |list| {
                list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .caption()
                                .text_color(rgb(palette.muted))
                                .child("Earlier conversations"),
                        )
                        .child(
                            Button::new("assistant-all", "All")
                                .kind(Kind::Quiet)
                                .small()
                                .render(palette)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(AssistantEvent::AllConversations);
                                })),
                        ),
                )
            })
            .children(recent.iter().take(EARLIER).map(|thread| {
                let id = thread.id;
                let when = thread
                    .started_at
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or_else(|_| String::new(), |at| units::ago(now, at.as_secs()));
                div()
                    .id(("earlier", usize::try_from(id).unwrap_or(usize::MAX)))
                    .px(px(S2))
                    .py(px(S1))
                    .rounded(px(RADIUS))
                    .hover(|row| row.bg(rgb(palette.hover)))
                    .cursor_pointer()
                    .child(div().small().truncate().child(thread.title.to_string()))
                    .child(div().caption().text_color(rgb(palette.muted)).child(when))
                    .on_click(cx.listener(move |assistant, _, _, cx| {
                        assistant.open_thread(id, cx);
                    }))
            }))
    }

    /// The first line of what people wrote about the table on screen,
    /// past its headings, if they wrote anything.
    fn noticed(&self) -> Option<(&str, &str)> {
        let shown = self.tray.iter().find(|chip| chip.label == "Table")?;
        let (schema, table) = shown.text.split_once('.')?;
        let written = self.rules.as_ref()?.knowledge.iter().find(|one| {
            one.table
                .as_ref()
                .is_some_and(|name| &*name.schema == schema && &*name.table == table)
        })?;
        let line = written
            .text
            .lines()
            .map(|line| line.trim().trim_start_matches("- "))
            .find(|line| !line.is_empty() && !line.starts_with('#'))?;
        Some((table, line))
    }

    fn footer(&self, palette: &Palette, window: &Window, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .px(px(S3))
            .pt(px(S2))
            .pb(px(S3))
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(self.over_composer(palette, cx))
            .child(self.composer_box(palette, window, cx))
    }

    /// What the next question builds on, what is being answered, and what
    /// the words typed mean here: over the question box, in the panel and
    /// in Converse.
    pub(super) fn over_composer(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .when(self.editing(), |d| {
                d.child(super::again::editing_line(&cx.entity().downgrade(), palette))
            })
            .children(self.waiting_line(palette, cx))
            .children(self.budget_line(palette))
            .children(super::ask::view::glimpses(self, palette))
            .children(self.too_long.map(|chars| {
                div()
                    .caption()
                    .text_color(rgb(palette.danger))
                    .child(format!(
                        "{chars} characters is too long to send (up to {}). Put long SQL in a query tab: the assistant sees it there.",
                        super::QUESTION_CHARS
                    ))
            }))
    }

    /// Send or Stop, as Converse's question box shows it.
    pub(super) fn send(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        let typed = !self.composer.read(cx).text().trim().is_empty();
        Self::send_button(palette, (typed, self.busy() && !typed), cx)
    }

    /// How far the AI goes here, in two words, said whole on hover; a
    /// press changes it.
    pub(super) fn reach(&self, palette: &Palette) -> gpui::Stateful<Div> {
        let on = self.place.as_ref().map(super::ask::environment_of);
        let said = match (self.rules.as_ref().map(Rules::running), on) {
            (Some(Running::Reads), Some(on)) => format!("Reads {on}"),
            (Some(Running::Ask), Some(_)) => "Asks before each query".to_owned(),
            _ => "Suggests only".to_owned(),
        };
        Button::new("converse-reach", said)
            .kind(Kind::Quiet)
            .icon(Icon::View)
            .small()
            .render(palette)
            .debug_selector(|| "converse-reach".to_owned())
            .tooltip(tip(promise(self.rules.as_ref()), None))
    }

    /// The model that answers; a press changes it.
    pub(super) fn model_button(&self, palette: &Palette) -> gpui::Stateful<Div> {
        let model = self.rules.as_ref().and_then(|rules| rules.model.as_deref());
        Button::new("converse-model", super::controls::model_name(model))
            .kind(Kind::Quiet)
            .small()
            .menu()
            .render(palette)
            .debug_selector(|| "converse-model".to_owned())
            .tooltip(tip("The model that answers", None))
    }

    /// Send, or Stop while an answer is written and nothing is typed.
    fn send_button(
        palette: &Palette,
        (typed, stop): (bool, bool),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        send_disc("assistant-send", (typed, stop), palette).on_click(cx.listener(
            move |assistant, _, _, cx| {
                if stop {
                    assistant.stop(cx);
                } else {
                    assistant.submit(cx);
                }
            },
        ))
    }

    fn composer_box(&self, palette: &Palette, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self.focus_handle(cx).is_focused(window);
        let typed = !self.composer.read(cx).text().trim().is_empty();
        let stop = self.busy() && !typed;
        composer_card(
            self.composer.clone(),
            (
                self.scope_label("assistant-scope"),
                self.spent(),
                self.model_name(),
            ),
            Self::send_button(palette, (typed, stop), cx),
            focused,
            palette,
        )
    }

    /// Where questions go and as whom; what the assistant may do there on
    /// hover.
    fn scope_label(&self, id: &'static str) -> impl IntoElement {
        let scope = self.place.as_ref().map_or("", |place| &*place.label);
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .truncate()
            .tooltip(tip(promise(self.rules.as_ref()), None))
            .child(format!("{scope} · as your login"))
    }

    /// What the conversation has cost so far, beside its model.
    pub(super) fn spent(&self) -> Option<gpui::Stateful<Div>> {
        let spend = self
            .turns
            .iter()
            .fold(sequelizer_ai::Spend::default(), |sum, turn| {
                sum.plus(turn.spend)
            });
        let said = super::thinking::took(0, spend);
        (!said.is_empty()).then(|| {
            div()
                .id("assistant-spent")
                .flex_none()
                .tabular()
                .tooltip(tip(
                    format!(
                        "This conversation so far: {}",
                        super::thinking::receipt(spend)
                    ),
                    None,
                ))
                .child(said)
        })
    }

    /// The answers model's name, without its provider.
    fn model_name(&self) -> SharedString {
        let model = self
            .rules
            .as_ref()
            .and_then(|rules| rules.model.as_deref())
            .map_or("No model set up", |model| {
                model.split_once('/').map_or(model, |(_, name)| name)
            });
        SharedString::from(model.to_owned())
    }

    /// Over the composer, once most of the month's AI limit is spent: how
    /// much, before questions stop.
    fn budget_line(&self, palette: &Palette) -> Option<Div> {
        let budget = self.rules.as_ref()?.budget?;
        budget.near().then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .caption()
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                .child(div().flex_1().min_w_0().child(format!(
                    "${:.2} of this month's ${:.2} AI limit spent.",
                    budget.spent, budget.limit
                )))
        })
    }

    /// Over the composer, while an answer is written or a question waits:
    /// what is happening (Stop is the composer's button), and the question
    /// asked next (which can be taken back). Nothing shows when the panel
    /// is idle.
    fn waiting_line(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let queued = self.queued();
        if !self.busy() && queued.is_none() {
            return None;
        }
        let answering = self.elapsed().map_or_else(
            || "Answering.".to_owned(),
            |secs| match self.turns.last().and_then(|turn| turn.spend.cost_usd) {
                Some(cost) => format!(
                    "Answering, {secs} s, {} so far.",
                    super::thinking::usd(cost)
                ),
                None => format!("Answering, {secs} s."),
            },
        );
        let status = match (self.busy(), queued) {
            (true, Some(_)) => {
                format!("{answering} Your next question is asked after this answer.")
            }
            (true, None) if self.turns.last().is_some_and(Turn::is_describing) => {
                "It goes on by itself: work on, or start another conversation.".to_owned()
            }
            (true, None) => format!("{answering} Type your next question: it waits for this one."),
            (false, Some(_)) if self.place.is_none() => {
                "Your question is asked once you\u{2019}re connected.".to_owned()
            }
            (false, Some(_)) if self.reading_tables() => {
                "Reading this database's tables first; then your question is asked.".to_owned()
            }
            (false, _) => "Your question is asked next.".to_owned(),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div().flex().items_center().gap(px(S2)).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(status),
                    ),
                )
                .children(queued.map(|question| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S1))
                        .px(px(S2))
                        .py(px(HAIR))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(palette.chip))
                        .child(
                            div()
                                .flex_none()
                                .caption()
                                .text_color(rgb(palette.muted))
                                .child("Next"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .small()
                                .child(question.to_owned()),
                        )
                        .child(
                            icon_button("assistant-unqueue", Icon::Close, palette.muted, palette)
                                .tooltip(tip("Don't ask it", None))
                                .on_click(cx.listener(|assistant, _, _, cx| assistant.unqueue(cx))),
                        )
                })),
        )
    }
}

/// The footer's line on what the assistant may do here.
fn promise(rules: Option<&Rules>) -> String {
    let Some(rules) = rules else {
        return "Read-only. Anything that changes data comes back as SQL for you.".to_owned();
    };
    match rules.reads() {
        Some(reads) if rules.access == AiAccess::DraftWrites => format!(
            "Reads · {} s · {} rows. A write it drafts waits for your approval, each one.",
            reads.timeout_secs, reads.rows
        ),
        Some(reads) => format!(
            "Read-only · {} s · {} rows. Anything that changes data comes back as SQL for you.",
            reads.timeout_secs, reads.rows
        ),
        None if rules.runs() => {
            "It runs reads and shows you the rows. None are sent to the model.".to_owned()
        }
        None => "It writes SQL; you run it.".to_owned(),
    }
}

fn short(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(CHIP_CHARS) {
        Some((at, _)) => format!("{}…", flat.get(..at).unwrap_or_default()),
        None => flat,
    }
}

/// One question and its answer, drawn by the panel and by the thread tab.
pub(super) fn turn_view(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    index: usize,
    turn: &Turn,
    palette: &Palette,
    wide: bool,
    runnable: bool,
) -> Div {
    let queries = turn.trace.iter().filter(|trace| trace.ran()).count();
    // The newest answer that asks offers its readings as buttons, in place
    // of its closing list.
    let offered = if index + 1 == assistant.turns.len() && matches!(turn.state, State::Done) {
        sequelizer_context::choices(&turn.answer).len()
    } else {
        0
    };
    let parts = sequelizer_context::parts(&turn.answer);
    let last = parts.len().saturating_sub(1);
    div()
        .group(turn_group(turn.id))
        .flex()
        .flex_col()
        .gap(px(S2))
        .map(|d| assistant.set_apart(d, this, (index, turn), palette))
        .children(
            turn.about
                .as_ref()
                .map(|about| super::about::card(this, turn.id, about, palette)),
        )
        .child(question_row(assistant, (index, turn), palette, wide))
        .children(said_so(this, turn, palette))
        .children(
            turn.described
                .as_ref()
                .map(|described| described_view(this, turn, described, palette)),
        )
        .children(turn.ask.as_ref().map(|asking| {
            super::ask::view::asking_view(
                this,
                assistant,
                index,
                asking,
                palette,
                (
                    index + 1 == assistant.turns.len(),
                    again_of(assistant, this, (index, turn), palette),
                ),
            )
        }))
        .when(turn.ask.is_none() && !turn.trace.is_empty(), |d| {
            d.child(steps_view(this, index, (turn, assistant.dialect()), palette, wide))
        })
        .children(
            assistant
                .pending()
                .filter(|pending| pending.turn == turn.id)
                .map(|pending| permission_card(assistant, this, pending, palette)),
        )
        .children(
            parts
                .into_iter()
                // A description's words are its card's.
                .filter(|_| turn.ask.is_none() && turn.described.is_none())
                .enumerate()
                .map(|(part, piece)| match piece {
                    Part::Text(text) if part == last => words_view(text, offered, palette),
                    Part::Text(text) => words_view(text, 0, palette),
                    Part::Sql(sql) if assistant.awaits_approval(sql) && turn.earlier => div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .child(sql_block(this, (index, part), sql, (assistant.target(), assistant.dialect()), palette))
                        .child(
                            div()
                                .caption()
                                .text_color(rgb(palette.muted))
                                .child("A write drafted in an earlier session: it isn't run from here. Add it to a query tab to check and run it yourself."),
                        ),
                    Part::Sql(sql) if assistant.awaits_approval(sql) => {
                        write_card(assistant, this, (index, part), sql, palette, runnable)
                    }
                    Part::Sql(sql) => {
                        sql_block(this, (index, part), sql, (assistant.target(), assistant.dialect()), palette)
                    }
                    Part::Go(place) => {
                        link_view(assistant, this, (index, part), &place, &turn.answer, palette)
                    }
                }),
        )
        .when(!turn.streaming.is_empty(), |d| {
            d.children(streaming_view(turn.revealed(), assistant.dialect(), palette))
        })
        .when(offered > 0, |d| {
            d.child(choice_buttons(this, &turn.answer, palette))
        })
        .children(
            assistant
                .keep_offer(index, turn)
                .map(|table| super::keep::keep_card(assistant, this, turn, table, palette)),
        )
        .children(
            turn.noticed
                .as_ref()
                .map(|noticed| super::noticed::noticed_view(this, turn.id, noticed, palette)),
        )
        // An answer in figures says it over its card.
        .when(turn.ask.is_none(), |d| {
            d.children(super::settle::lines(this, assistant, index, palette))
        })
        .children(state_and_again(assistant, this, (index, turn), queries, palette).into_iter().flatten())
}

/// How the turn ended, and on the newest its versions and Retry: in the
/// bar of an answer in words, else in a row of their own.
fn state_and_again(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    (index, turn): (usize, &Turn),
    queries: usize,
    palette: &Palette,
) -> [Option<Div>; 2] {
    let newest = index + 1 == assistant.turns.len();
    // A turn read in phases has them on its trail's line.
    let controls = turn
        .ask
        .is_none()
        .then(|| again_of(assistant, this, (index, turn), palette))
        .flatten();
    let in_bar = matches!(turn.state, State::Done);
    let (bar, row) = if in_bar {
        (controls, None)
    } else {
        (None, controls.map(Styled::self_end))
    };
    [
        Some(state_view(turn, queries, palette, this, (newest, bar))),
        row,
    ]
}

/// Retry and the versions, on the newest turn once it isn't working.
fn again_of(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    (index, turn): (usize, &Turn),
    palette: &Palette,
) -> Option<Div> {
    let newest = index + 1 == assistant.turns.len();
    let may = assistant.may_retry();
    // One that failed has its ways on under it, in words.
    let gave_up = turn.ask.as_ref().is_some_and(|asking| asking.why.is_some());
    let failed = matches!(turn.state, State::Failed { .. }) || gave_up;
    let edits = may && !gave_up;
    (newest && (may || turn.again.count() > 1) && !matches!(turn.state, State::Working(_)))
        .then(|| super::again::again_controls(this, turn, palette, ((may, edits), may && !failed)))
}

/// The person's question, on the right; outlined while it is asked another
/// way.
fn question_row(
    assistant: &Assistant,
    (index, turn): (usize, &Turn),
    palette: &Palette,
    wide: bool,
) -> Div {
    let newest = index + 1 == assistant.turns.len();
    let editing = newest && assistant.editing();
    div().self_end().child(
        div()
            .max_w(px(if wide { 560. } else { 300. }))
            .px(px(S3))
            .py(px(S2))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(if editing {
                palette.accent
            } else {
                palette.hover_side
            }))
            .bg(rgb(palette.hover_side))
            .map(|bubble| question_words(bubble, turn, assistant.dialect(), palette)),
    )
}

/// The person's words; for SQL of their own, its first lines as code, and
/// for a query they changed, what they changed.
fn question_words(bubble: Div, turn: &Turn, dialect: Dialect, palette: &Palette) -> Div {
    /// Past these, the card under it has the rest.
    const LINES: usize = 6;
    match turn.own.as_ref().map(|own| (own.whose, &own.sql)) {
        Some((Whose::Typed, sql)) => bubble
            .overflow_hidden()
            .children(
                // Wrapped, not cut: the bubble has nowhere to scroll.
                crate::sql_text::lines(sql, dialect, LINES, palette)
                    .into_iter()
                    .map(gpui::Styled::whitespace_normal),
            )
            .when(sql.lines().count() > LINES, |d| {
                d.child(div().text_color(rgb(palette.muted)).child("…"))
            }),
        Some((Whose::Changed | Whose::Written, _)) => bubble
            .flex()
            .items_center()
            .gap(px(S2))
            .child(icon(Icon::Code, ICON, palette.muted))
            .child(div().min_w_0().prose().child(turn.question.to_string())),
        None => bubble.prose().child(turn.question.to_string()),
    }
}

/// What came of a question that says something is so: kept, or held
/// against the rows.
fn said_so(this: &WeakEntity<Assistant>, turn: &Turn, palette: &Palette) -> Vec<Div> {
    let told = turn.told.as_deref();
    let against = turn.against.as_deref();
    told.map(|told| told_view(this, turn.id, told, palette))
        .into_iter()
        .chain(against.map(|against| against_view(this, turn.id, against, palette)))
        .collect()
}

/// The steps an answer took: while it works, each as it is done; once it
/// ends, one line with how long it worked and how many steps, opening to
/// each.
fn steps_view(
    this: &WeakEntity<Assistant>,
    index: usize,
    (turn, dialect): (&Turn, Dialect),
    palette: &Palette,
    wide: bool,
) -> Div {
    let steps = turn.trace.len();
    let counted = format!("{steps} step{}", if steps == 1 { "" } else { "s" });
    // Every step as it is done: the last line under it is what goes on now.
    if matches!(turn.state, State::Working(_)) && !turn.steps_open {
        return div().flex().flex_col().gap(px(TIGHT)).children(
            turn.trace
                .iter()
                .map(|trace| trace_row(trace, dialect, palette)),
        );
    }
    let said = match (&turn.state, turn.took) {
        (State::Working(_), _) => format!("Working · {counted}"),
        (State::Stopped(_), _) => format!("Stopped · {counted}"),
        (_, Some(secs)) if secs > 0 => format!("Worked for {} · {counted}", units::secs_said(secs)),
        _ => counted,
    };
    let cost = super::thinking::took(0, turn.spend);
    let said = if cost.is_empty() {
        said
    } else {
        format!("{said} · {cost}")
    };
    let this = WeakEntity::clone(this);
    let open = turn.steps_open;
    div()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .child(worked(
            ("steps", index),
            said,
            open,
            palette,
            move |_, _, cx| {
                this.update(cx, |assistant, cx| assistant.toggle_steps(index, cx))
                    // The window closed meanwhile.
                    .ok();
            },
        ))
        .when(open, |d| {
            d.child(super::ask::view::enter(
                ("steps-open", index),
                opened(palette).child(trace_view(turn, dialect, palette, wide)),
            ))
        })
}

/// The steps an answer took, each on a line; in the thread tab, each
/// statement whole.
fn trace_view(turn: &Turn, dialect: Dialect, palette: &Palette, wide: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(HAIR))
        .children(turn.trace.iter().map(|trace| {
            let row = trace_row(trace, dialect, palette);
            match trace {
                // The thread tab shows each statement whole.
                Trace::Thought { words, .. } => div()
                    .flex()
                    .flex_col()
                    .gap(px(HAIR))
                    .child(row)
                    .children(super::thinking::whole(words, palette)),
                Trace::Ran { sql, .. } if wide => {
                    div().flex().flex_col().gap(px(HAIR)).child(row).child(
                        div()
                            .ml(px(S4))
                            .px(px(S2))
                            .py(px(S1))
                            .rounded(px(RADIUS_SMALL))
                            .bg(rgb(palette.work))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .small()
                            .mono()
                            .child(sql.to_string()),
                    )
                }
                _ => row,
            }
        }))
}

/// The words of the step being answered, as they arrive: drawn as the
/// answer will be, except that SQL is shown and offers nothing until it
/// is whole.
fn streaming_view(streaming: &str, dialect: Dialect, palette: &Palette) -> Vec<gpui::AnyElement> {
    // Words flow in; a query or a table is drawn only once whole, a quiet
    // line standing in for it while it is written.
    let (whole, writing) = sequelizer_context::drawable(streaming);
    let parts = sequelizer_context::parts(whole);
    let blocks = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(at, part)| match part {
            Part::Text(text) => words_view(text, 0, palette).into_any_element(),
            // A block that just became whole comes in once.
            Part::Sql(sql) => super::ask::view::enter(
                ("streamed-sql", blocks * 100 + at),
                div()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.input))
                    .px(px(S3))
                    .py(px(S2))
                    .small()
                    .overflow_hidden()
                    .children(crate::sql_text::lines(sql, dialect, usize::MAX, palette)),
            )
            .into_any_element(),
            Part::Go(_) => div().into_any_element(),
        })
        .chain(writing.map(|writing| writing_line(writing, palette).into_any_element()))
        .collect()
}

/// Stands in for a block being written: its height kept, its words
/// breathing.
fn writing_line(writing: sequelizer_context::Writing, palette: &Palette) -> impl IntoElement {
    use gpui::{Animation, AnimationExt as _};
    let words = match writing {
        sequelizer_context::Writing::Code => "Writing the query…",
        sequelizer_context::Writing::Table => "Writing a table…",
    };
    div()
        .h(px(36.))
        .px(px(S3))
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.work))
        .small()
        .text_color(rgb(palette.muted))
        .child(icon(
            if writing == sequelizer_context::Writing::Code {
                Icon::Code
            } else {
                Icon::Database
            },
            ICON_SMALL,
            palette.muted,
        ))
        .child(words)
        .with_animation(
            "writing-block",
            Animation::new(std::time::Duration::from_millis(1_400))
                .repeat()
                .with_easing(gpui::pulsating_between(0.5, 1.)),
            Styled::opacity,
        )
}

/// An answer that asks which reading the person means: each reading a
/// button that asks it, so a click answers the question.
fn choice_buttons(this: &WeakEntity<Assistant>, answer: &str, palette: &Palette) -> Div {
    div().flex().flex_wrap().gap(px(S1)).children(
        sequelizer_context::choices(answer)
            .into_iter()
            .enumerate()
            .map(|(at, choice)| {
                let this = WeakEntity::clone(this);
                let (plain, _, _) = markdown::marked(choice);
                let words = plain.trim_end_matches(['?', '.', ';']).trim().to_owned();
                Button::new(("choice", at), short(&words))
                    .kind(Kind::Secondary)
                    .small()
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |assistant, cx| assistant.ask(&words, cx))
                            .ok();
                    })
            }),
    )
}

/// An answer's words, block by block, without the last `unsaid` blocks,
/// which are drawn as buttons instead.
fn words_view(text: &str, unsaid: usize, palette: &Palette) -> Div {
    markdown::view(text, unsaid, palette)
}

/// What a look in the catalog did, before what it looked at.
fn looked_said(tool: &str) -> &'static str {
    match tool {
        "describe_table" => "Looked at",
        "find_tables" => "Looked for",
        "facts" => "Read what is known of",
        _ => "Looked up",
    }
}

fn trace_row(trace: &Trace, dialect: Dialect, palette: &Palette) -> Div {
    let row = div()
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .small()
        .text_color(rgb(palette.muted));
    match trace {
        Trace::Thought {
            said, ms, spend, ..
        } => row
            .child(icon(Icon::Sparkle, ICON_SMALL, palette.accent))
            .child(div().flex_1().min_w_0().truncate().child(*said))
            .child(
                div()
                    .flex_none()
                    .tabular()
                    .child(super::thinking::took(*ms, *spend)),
            ),
        Trace::Remembered { table, note } => row
            .child(icon(Icon::Bookmark, ICON_SMALL, palette.accent))
            .child(div().flex_none().mono().child("knew"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("{}: {note}", dialect.said(table))),
            ),
        Trace::Looked { tool, what } => row
            .child(icon(Icon::Database, ICON_SMALL, palette.muted))
            .child(div().flex_none().child(looked_said(tool)))
            .child(div().min_w_0().truncate().child(what.to_string())),
        Trace::Ran { sql, said, ok, how } => row
            .child(icon(
                if *ok { Icon::Check } else { Icon::Alert },
                ICON_SMALL,
                if *ok { palette.ok } else { palette.danger },
            ))
            .child(div().flex_none().mono().child(how.tool()))
            .child(div().min_w_0().flex_1().truncate().mono().child(short(sql)))
            .child(
                div()
                    .flex_none()
                    .max_w(px(200.))
                    .truncate()
                    .child(said.to_string()),
            ),
    }
}

/// Where an answer's link leads: a table as a card, a screen as a button,
/// and nothing for one that leads nowhere here.
fn link_view(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    (index, part): (usize, usize),
    place: &sequelizer_context::Place<'_>,
    words: &str,
    palette: &Palette,
) -> Div {
    let Some(going) = assistant.going(*place) else {
        return div();
    };
    match assistant.table_of(&going) {
        Some(table) => {
            let id = index * 1_000 + part;
            super::table_card::table_card(this, assistant, id, (table, going, words), palette)
        }
        None => go_button(this, (index, part), going, place, palette),
    }
}

/// An answer's link: a button the person may press to go there. Its
/// words are the app's, never the model's.
fn go_button(
    this: &WeakEntity<Assistant>,
    id: (usize, usize),
    going: Going,
    place: &sequelizer_context::Place<'_>,
    palette: &Palette,
) -> Div {
    let this = WeakEntity::clone(this);
    div().flex().child(
        Button::new(("go", id.0 * 1_000 + id.1), place.button())
            .kind(Kind::Secondary)
            .small()
            .render(palette)
            .on_click(move |_, _, cx| {
                // Each press sends its own copy of where to go.
                let going = going.clone();
                this.update(cx, |_, cx| cx.emit(AssistantEvent::Go(going)))
                    .ok();
            }),
    )
}

/// "Add to Query 2": the tab by its name, where that is short enough for a
/// button.
fn add_to(name: &str) -> String {
    if name.chars().count() <= 24 {
        format!("Add to {name}")
    } else {
        "Add to the open query".to_owned()
    }
}

/// SQL the model wrote for the person: never run by the assistant.
fn sql_block(
    this: &WeakEntity<Assistant>,
    id: (usize, usize),
    sql: &str,
    (target, dialect): (Option<&SharedString>, Dialect),
    palette: &Palette,
) -> Div {
    let (index, part) = id;
    let ids = (index * 1_000 + part, index * 1_000 + part + 500);
    // Each button reads the query from the answer when pressed.
    let (apply, open, copy) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .overflow_hidden()
        .child(
            div()
                .pl(px(S3))
                .pr(px(S1))
                .h(px(30.))
                .flex()
                .items_center()
                .gap(px(HAIR))
                .bg(rgb(palette.stripe))
                .border_b_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .flex_1()
                        .caption()
                        .medium()
                        .text_color(rgb(palette.muted))
                        .child("SQL · not run"),
                )
                .children(target.map(|name| {
                    Button::new(("add-sql", ids.0), add_to(name))
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            apply
                                .update(cx, |assistant, cx| {
                                    if let Some(sql) = assistant.answer_sql(index, part) {
                                        cx.emit(AssistantEvent::AddSql(sql.into()));
                                    }
                                })
                                .ok();
                        })
                }))
                .child(
                    Button::new(
                        ("open-sql", ids.0),
                        if target.is_some() {
                            "New tab"
                        } else {
                            "Open in Query"
                        },
                    )
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        open.update(cx, |assistant, cx| {
                            if let Some(sql) = assistant.answer_sql(index, part) {
                                cx.emit(AssistantEvent::OpenSql(sql.into()));
                            }
                        })
                        .ok();
                    }),
                )
                .child(
                    Button::new(("copy-sql", ids.1), "Copy")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            if let Some(assistant) = copy.upgrade()
                                && let Some(sql) = assistant.read(cx).answer_sql(index, part)
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(sql.to_owned()));
                            }
                        }),
                ),
        )
        .child(across(
            ("sql-lines", ids.0),
            div()
                .px(px(S3))
                .py(px(S2))
                .small()
                .bg(rgb(palette.input))
                .children(crate::sql_text::lines(sql, dialect, usize::MAX, palette)),
        ))
}

/// The model wants to run a query, to read it or to time it: the person
/// allows it once, for the rest of the conversation, or not.
fn permission_card(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    pending: &super::Pending,
    palette: &Palette,
) -> Div {
    let timed = pending.how == super::How::Timed;
    let database = assistant
        .place
        .as_ref()
        .map_or("", |place| &*place.database);
    let button = |id: &'static str, label: &'static str, kind: Kind, decision: Decision| {
        let this = WeakEntity::clone(this);
        Button::new(id, label)
            .kind(kind)
            .small()
            .render(palette)
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| assistant.decide(decision, cx))
                    .ok();
            })
    };
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.warning))
        .bg(rgb(palette.work))
        .child(
            div()
                .px(px(S2))
                .h(px(28.))
                .flex()
                .items_center()
                .gap(px(S1))
                .border_b_1()
                .border_color(rgb(palette.border))
                .caption()
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                .child(if timed {
                    "It wants to run a query to time it"
                } else {
                    "It wants to run a query"
                }),
        )
        .child(div().px(px(S2)).pt(px(S2)).small().child(format!(
            "On {database}: read-only, stopped after {} s. {}",
            Limits::default().statement_timeout.as_secs(),
            if timed {
                "Only its plan comes back."
            } else {
                "Its rows go to the model."
            }
        )))
        .child(
            div()
                .px(px(S2))
                .py(px(S2))
                .small()
                .mono()
                .child(pending.sql.to_string()),
        )
        .child(
            div()
                .px(px(S2))
                .pb(px(S2))
                .flex()
                .items_center()
                .gap(px(S1))
                .child(button(
                    "timing-once",
                    "Allow once",
                    Kind::Primary,
                    Decision::Once,
                ))
                .child(button(
                    "timing-thread",
                    "Allow for this conversation",
                    Kind::Secondary,
                    Decision::Thread,
                ))
                .child(button("timing-deny", "Deny", Kind::Quiet, Decision::Deny)),
        )
}

/// A write the AI drafted, waiting for the person: try it, approve it,
/// open it in the editor, or discard it.
fn write_card(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    (turn, part): (usize, usize),
    sql: &str,
    palette: &Palette,
    runnable: bool,
) -> Div {
    let stage = assistant.write_stage(turn, part);
    let open = stage.is_none_or(WriteStage::open);
    let confirming = matches!(stage, Some(WriteStage::Confirm { .. }));
    let busy = assistant.writing.is_some();
    let may_try = assistant.may_try();
    let (said, colour) = write_said(stage, may_try, palette);
    let buttons = if confirming {
        run_buttons(this, (turn, part), sql, runnable, busy, palette)
    } else {
        write_buttons(this, (turn, part), sql, open, busy, may_try, palette)
    };
    let typed = assistant
        .confirm_field()
        .filter(|_| confirming)
        .map(|field| {
            let name = assistant
                .place
                .as_ref()
                .map_or("", |place| &*place.database);
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .small()
                        .child(format!("Production: type {name} to run it.")),
                )
                .child(field.clone())
        });
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(if open || confirming {
            palette.warning
        } else {
            palette.border
        }))
        .bg(rgb(palette.work))
        .child(
            div()
                .px(px(S2))
                .h(px(28.))
                .flex()
                .items_center()
                .gap(px(S1))
                .border_b_1()
                .border_color(rgb(palette.border))
                .caption()
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                .child("A write the AI drafted · each one waits for you"),
        )
        .child(
            div()
                .px(px(S2))
                .py(px(S2))
                .small()
                .mono()
                .child(sql.to_owned()),
        )
        .child(
            div()
                .px(px(S2))
                .pb(px(S2))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(div().small().text_color(rgb(colour)).child(said))
                .children(typed)
                .child(buttons)
                .child(
                    div()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("Runs as you, in this window's session. Goes to the audit log with your question, the SQL, your login and the result."),
                ),
        )
}

/// A planned write's buttons: Run it (once the name is typed, on
/// production) and Cancel.
fn run_buttons(
    this: &WeakEntity<Assistant>,
    (turn, part): (usize, usize),
    sql: &str,
    runnable: bool,
    busy: bool,
    palette: &Palette,
) -> Div {
    let (on_run, on_cancel) = (WeakEntity::clone(this), WeakEntity::clone(this));
    let id = turn * 1_000 + part;
    // The listener keeps its own copy of the statement.
    let sql = sql.to_owned();
    div()
        .flex()
        .items_center()
        .gap(px(S1))
        .child(
            Button::new(("run-write", id), "Run it")
                .kind(Kind::Primary)
                .small()
                .disabled(busy || !runnable)
                .render(palette)
                .on_click(move |_, _, cx| {
                    on_run
                        .update(cx, |assistant, cx| {
                            assistant.run_write(turn, part, &sql, true, cx);
                        })
                        .ok();
                }),
        )
        .child(
            Button::new(("cancel-write", id), "Cancel")
                .kind(Kind::Quiet)
                .small()
                .disabled(busy)
                .render(palette)
                .on_click(move |_, _, cx| {
                    on_cancel
                        .update(cx, |assistant, cx| assistant.cancel_write(turn, part, cx))
                        .ok();
                }),
        )
}

/// The card's buttons: Approve…, Try it, Open in editor, Discard.
fn write_buttons(
    this: &WeakEntity<Assistant>,
    (turn, part): (usize, usize),
    sql: &str,
    open: bool,
    busy: bool,
    may_try: bool,
    palette: &Palette,
) -> Div {
    let (on_approve, on_try, on_open, on_discard) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    let id = turn * 1_000 + part;
    // Each button's listener keeps its own copy of the statement.
    let (sql_tried, sql_approved, sql_opened) =
        (sql.to_owned(), sql.to_owned(), Box::<str>::from(sql));
    div()
        .flex()
        .items_center()
        .gap(px(S1))
        .when(open, |row| {
            row.child(
                Button::new(("approve-write", id), "Approve…")
                    .kind(Kind::Primary)
                    .small()
                    .disabled(busy)
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        on_approve
                            .update(cx, |assistant, cx| {
                                assistant.approve(turn, part, &sql_approved, cx);
                            })
                            .ok();
                    }),
            )
            .when(may_try, |row| {
                row.child(
                    Button::new(("try-write", id), "Try it")
                        .kind(Kind::Secondary)
                        .small()
                        .disabled(busy)
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            on_try
                                .update(cx, |assistant, cx| {
                                    assistant.run_write(turn, part, &sql_tried, false, cx);
                                })
                                .ok();
                        }),
                )
            })
        })
        .child(
            Button::new(("open-write", id), "Open in editor")
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .on_click(move |_, _, cx| {
                    let sql = sql_opened.clone();
                    on_open
                        .update(cx, |_, cx| cx.emit(AssistantEvent::OpenSql(sql)))
                        .ok();
                }),
        )
        .when(open, |row| {
            row.child(
                Button::new(("discard-write", id), "Discard")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(busy)
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        on_discard
                            .update(cx, |assistant, cx| assistant.discard_write(turn, part, cx))
                            .ok();
                    }),
            )
        })
}

/// What the card says of where its write has got to, and in what colour.
fn write_said(stage: Option<&WriteStage>, may_try: bool, palette: &Palette) -> (String, u32) {
    match stage {
        None if may_try => (
            "Nothing has run. Try it first: it runs and is rolled back.".to_owned(),
            palette.muted,
        ),
        None => (
            "Nothing has run. On production there is no trial run; the server checks it before it runs.".to_owned(),
            palette.muted,
        ),
        Some(WriteStage::Planning { .. }) => (
            "Planning it, to say what it changes. Nothing runs.".to_owned(),
            palette.muted,
        ),
        Some(WriteStage::Confirm { said, .. }) => (said.to_string(), palette.work_text),
        Some(WriteStage::Trying) => ("Trying it, to roll back…".to_owned(), palette.muted),
        Some(WriteStage::Tried { rows }) => (
            format!("Trial run, rolled back: {} would change.", rows_said(*rows)),
            palette.work_text,
        ),
        Some(WriteStage::Running) => ("Running…".to_owned(), palette.muted),
        Some(WriteStage::Ran { rows }) => (format!("Ran: {} changed.", rows_said(*rows)), palette.ok),
        Some(WriteStage::Discarded) => ("Discarded. Nothing ran.".to_owned(), palette.muted),
        Some(WriteStage::Failed(why)) => (format!("Not run: {why}"), palette.danger),
    }
}

fn state_view(
    turn: &Turn,
    queries: usize,
    palette: &Palette,
    this: &WeakEntity<Assistant>,
    (newest, controls): (bool, Option<Div>),
) -> Div {
    let quiet = div().caption().text_color(rgb(palette.muted));
    match &turn.state {
        // A turn read in phases says its own steps and spend in one line.
        State::Working(_) | State::Done if turn.ask.is_some() || turn.described.is_some() => div(),
        // Only something said: its line says what came of it.
        State::Done
            if (turn.told.is_some() || turn.against.is_some()) && turn.answer.is_empty() =>
        {
            div()
        }
        State::Working(doing) => quiet
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(shimmer(("working", turn.id), *doing, palette))
            .children(
                // Once it writes, the words say more than what led there.
                super::thinking::now(&turn.thinking, palette).filter(|_| turn.streaming.is_empty()),
            ),
        State::Stopped(why) => quiet.child(why.to_string()),
        State::Done => answer_bar(turn, queries, palette, this, newest).children(controls),
        State::Failed { trouble, settings } => {
            failure_view(trouble, *settings, palette, this, newest)
        }
    }
}

/// Under a finished answer: Copy, then where it came from. Always there
/// on the newest answer; on earlier ones it shows when the turn is hovered,
/// its room kept so nothing moves.
fn answer_bar(
    turn: &Turn,
    queries: usize,
    palette: &Palette,
    this: &WeakEntity<Assistant>,
    newest: bool,
) -> Div {
    let id = turn.id;
    let this = WeakEntity::clone(this);
    let hover = palette.hover_side;
    div()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(S1))
        .caption()
        .text_color(rgb(palette.muted))
        .when(!newest, |d| {
            d.opacity(0.).group_hover(turn_group(id), |s| s.opacity(1.))
        })
        .child(
            div()
                .id(SharedString::from(format!("copy-answer-{id}")))
                .size(px(24.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(hover)))
                .child(icon(Icon::Copy, ICON_SMALL, palette.muted))
                .on_click(move |_, _, cx| {
                    if let Some(assistant) = this.upgrade()
                        && let Some(turn) = assistant.read(cx).turns.iter().find(|t| t.id == id)
                    {
                        // The clipboard keeps its own copy.
                        cx.write_to_clipboard(ClipboardItem::new_string(turn.answer.clone()));
                    }
                }),
        )
        .child(div().min_w_0().truncate().child(source_line(turn, queries)))
}

/// The hover group a turn's own controls show in.
fn turn_group(id: u64) -> SharedString {
    format!("turn-{id}").into()
}

/// A failed answer: what went wrong in plain words, the provider's own
/// words under them, and the ways forward: the page of Settings that puts
/// it right, asking again when the failure was passing, or a new
/// conversation when this one has grown too long.
fn failure_view(
    trouble: &sequelizer_ai::Trouble,
    settings: Option<Page>,
    palette: &Palette,
    this: &WeakEntity<Assistant>,
    newest: bool,
) -> Div {
    let headline = super::headline(trouble.cause);
    let passing = newest && trouble.cause.passing();
    let afresh = newest && trouble.cause == sequelizer_ai::Cause::TooLong;
    // A model that may answer again is tried again, or another one is.
    let settings = settings.or_else(|| passing.then_some(Page::Pick));
    let (on_again, on_afresh, on_settle) = (this.clone(), this.clone(), this.clone());
    let kept = if passing {
        " Your question is kept."
    } else {
        ""
    };
    let said = headline.map_or_else(
        || trouble.said.to_string(),
        |headline| format!("{headline}.{kept}"),
    );
    // What to do; the provider's own words are a hover away.
    let own = headline.is_some().then(|| trouble.said.to_string());
    let under = Some(&trouble.fix)
        .filter(|fix| !fix.is_empty())
        .or_else(|| own.as_ref().map(|_| &trouble.said))
        .filter(|line| !line.is_empty())
        .map(ToString::to_string);
    div()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .child(
            trouble_strip(said.into(), palette)
                .children(settings.map(|page| {
                    let words = match page {
                        Page::Pick if passing => "Use another model",
                        page => super::settings_words(page),
                    };
                    Button::new("assistant-settings", words)
                        .kind(if passing {
                            Kind::Quiet
                        } else {
                            Kind::Secondary
                        })
                        .render(palette)
                        .debug_selector(|| "assistant-settings".to_owned())
                        .on_click(move |_, _, cx| {
                            on_settle
                                .update(cx, |_, cx| cx.emit(AssistantEvent::Settle(page)))
                                // The window closed meanwhile.
                                .ok();
                        })
                }))
                .when(passing, |row| {
                    row.child(
                        Button::new("assistant-again", "Try again")
                            .icon(Icon::Retry)
                            .render(palette)
                            .debug_selector(|| "assistant-again".to_owned())
                            .on_click(move |_, _, cx| {
                                // The window closed meanwhile.
                                on_again.update(cx, Assistant::try_again).ok();
                            }),
                    )
                })
                .when(afresh, |row| {
                    row.child(
                        Button::new("assistant-afresh", "New conversation")
                            .render(palette)
                            .on_click(move |_, _, cx| {
                                // The window closed meanwhile.
                                on_afresh.update(cx, Assistant::forget).ok();
                            }),
                    )
                }),
        )
        .children(under.map(|line| {
            div()
                .id("assistant-trouble")
                .px(px(S3))
                .small()
                .text_color(rgb(palette.muted))
                .when_some(own, |d, own| d.tooltip(tip(own, None)))
                .child(line)
        }))
}

/// Where the answer came from and what it cost.
pub(super) fn source_line(turn: &Turn, queries: usize) -> String {
    let model = turn
        .model
        .split_once('/')
        .map_or(&*turn.model, |(_, name)| name);
    let knew = if turn
        .trace
        .iter()
        .any(|trace| matches!(trace, Trace::Remembered { .. }))
    {
        "knowledge, "
    } else {
        ""
    };
    let ran = match queries {
        0 => format!("{knew}the catalog"),
        1 => format!("{knew}the catalog and 1 query"),
        n => format!("{knew}the catalog and {n} queries"),
    };
    let receipt = super::thinking::receipt(turn.spend);
    if receipt.is_empty() {
        format!("From {ran} · {model}")
    } else {
        format!("From {ran} · {model} · {receipt}")
    }
}

/// The round send button: Send when something is typed, Stop while an
/// answer is written and nothing is.
fn send_disc(
    id: &'static str,
    (typed, stop): (bool, bool),
    palette: &Palette,
) -> gpui::Stateful<Div> {
    let (fill, ink, words) = if stop {
        (palette.work_text, palette.work, "Stop the answer")
    } else if typed {
        (palette.accent, palette.on_accent, "Ask (↵) · new line ⇧↵")
    } else {
        (palette.chip, palette.muted, "Type a question to ask it")
    };
    div()
        .id(id)
        .flex_none()
        .size(px(28.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(fill))
        .when(stop || typed, Styled::cursor_pointer)
        .tooltip(tip(words, None))
        .child(icon(
            if stop { Icon::Stop } else { Icon::ArrowUp },
            ICON_SMALL,
            ink,
        ))
}

/// The question box as a card: the text on top, growing with it; under
/// it where questions go, the model and the send button.
fn composer_card(
    input: impl IntoElement,
    (scope, spent, model): (impl IntoElement, Option<gpui::Stateful<Div>>, SharedString),
    button: impl IntoElement,
    focused: bool,
    palette: &Palette,
) -> Div {
    composer_frame(focused, palette)
        .child(div().px(px(S3)).pt(px(S2)).pb(px(HAIR)).child(input))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .pl(px(S3))
                .pr(px(TIGHT))
                .pb(px(TIGHT))
                .caption()
                .text_color(rgb(palette.muted))
                .child(scope)
                .children(spent)
                .child(div().flex_none().child(model))
                .child(button),
        )
}

/// The question box's edge: the accent and its ring while typed in.
pub(super) fn composer_frame(focused: bool, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(if focused {
            palette.accent
        } else {
            palette.strong
        }))
        .bg(rgb(palette.work))
        .shadow(vec![gpui::BoxShadow {
            inset: false,
            color: gpui::rgba(if focused {
                palette.focus
            } else {
                palette.shadow
            })
            .into(),
            offset: gpui::point(px(0.), px(if focused { 0. } else { 1. })),
            blur_radius: px(if focused { 0. } else { 3. }),
            spread_radius: px(if focused { 3. } else { 0. }),
        }])
}

/// Words that shine while something works: a soft band of light passes
/// over them, left to right, every 1.6 s. Only while drawn; nothing runs
/// once the work ends.
pub(in crate::shell) fn shimmer(
    id: impl Into<gpui::ElementId>,
    words: impl Into<SharedString>,
    palette: &Palette,
) -> gpui::AnyElement {
    use gpui::{Animation, AnimationExt as _};
    let (dim, lit) = (palette.muted, palette.work_text);
    let words = words.into();
    div()
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(1_600)).repeat(),
            move |line, t| {
                let shine = shine(&words, t, dim, lit);
                // A shared string: each frame takes a reference.
                line.child(gpui::StyledText::new(words.clone()).with_highlights(shine))
            },
        )
        .into_any_element()
}

/// Each character's colour as the band, centred at `t` (0 to 1, with room
/// to enter and leave), passes over it.
fn shine(
    words: &str,
    t: f32,
    dim: u32,
    lit: u32,
) -> Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> {
    const BAND: f32 = 0.18;
    let count = words.chars().count().max(1);
    let centre = t * (1. + 2. * BAND) - BAND;
    words
        .char_indices()
        .enumerate()
        .map(|(at, (byte, c))| {
            let place = (units::px_of(at) + 0.5) / units::px_of(count);
            let light = (1. - (place - centre).abs() / BAND).clamp(0., 1.);
            let style = gpui::HighlightStyle {
                color: Some(rgb(blend(dim, lit, light * light * (3. - 2. * light))).into()),
                ..gpui::HighlightStyle::default()
            };
            (byte..byte + c.len_utf8(), style)
        })
        .collect()
}

/// `from` moved toward `to` by `share` (0 to 1), channel by channel.
fn blend(from: u32, to: u32, share: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = ((from >> shift) & 0xFF, (to >> shift) & 0xFF);
        let wide = |c: u32| units::px_of(usize::try_from(c).unwrap_or(0));
        let (a, b) = (wide(a), wide(b));
        let mixed = units::index_of((a + (b - a) * share).round(), 255);
        u32::try_from(mixed).unwrap_or(0) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shine_passes_and_blends_between_the_two_colours() {
        assert_eq!(blend(0x00_0000, 0xFF_FFFF, 0.), 0x00_0000);
        assert_eq!(blend(0x00_0000, 0xFF_FFFF, 1.), 0xFF_FFFF);
        assert_eq!(blend(0x10_2030, 0x10_2030, 0.5), 0x10_2030);
        // Before the band enters, every letter is dim; at its middle, the
        // middle letter is lit and the ends are not.
        let dim = |t| shine("Working", t, 0x00_0000, 0xFF_FFFF);
        assert!(
            dim(0.)
                .iter()
                .all(|(_, s)| s.color == Some(rgb(0x00_0000).into()))
        );
        let middle = dim(0.5);
        assert_eq!(middle.len(), 7);
        assert_eq!(
            middle.get(3).and_then(|(_, s)| s.color),
            Some(rgb(0xFF_FFFF).into())
        );
        assert_eq!(
            middle.first().and_then(|(_, s)| s.color),
            Some(rgb(0x00_0000).into())
        );
    }

    #[test]
    fn chips_are_cut_and_flattened() {
        assert_eq!(short("select *\n  from t"), "select * from t");
    }

    #[test]
    fn a_long_chip_is_cut() {
        assert_eq!(short(&"x".repeat(60)).chars().count(), CHIP_CHARS + 1);
    }
}
