//! How the assistant panel draws: one anatomy on every screen. Header and
//! promise, the "Looking at" tray, the turns (or questions to start from),
//! then the scope, the composer and the read-only limits.

use std::ops::Range;

use gpui::{
    ClipboardItem, Context, Div, HighlightStyle, IntoElement, ParentElement, Render, SharedString,
    Styled, StyledText, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::{Block, Part};
use sequelizer_engine::AiAccess;

use super::writes::{WriteStage, rows_said};
use super::{
    Assistant, AssistantEvent, Chip, Decision, Going, Rules, State, Trace, Turn, starters,
};
use crate::assets::Icon;
use crate::settings::Page;
use crate::theme::Palette;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS, RADIUS_SMALL, S1, S2, S3, S4, TABS};
use crate::theme::ty::Type;
use crate::ui::{Button, Kind, icon, icon_button, tip};
use crate::{units, windows};
use sequelizer_pg::Limits;

/// The panel's width: room for a sentence and a short query side by side
/// with the work, never more than a third of a laptop's window.
pub const DOCK: f32 = 380.;

/// The longest a tray item is shown; the whole of it is sent.
const CHIP_CHARS: usize = 44;

/// Earlier conversations listed under the starters.
const EARLIER: usize = 5;

impl Render for Assistant {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let runnable = self.may_run(cx);
        let body = if self.turns.is_empty() {
            self.starters(palette, cx)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(S4))
                .children(self.turns.iter().enumerate().map(|(index, turn)| {
                    turn_view(
                        self,
                        &cx.entity().downgrade(),
                        index,
                        turn,
                        palette,
                        false,
                        runnable,
                    )
                }))
        };
        div()
            .w(px(DOCK))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.dock))
            .text_color(rgb(palette.dock_text))
            .border_l_1()
            .border_color(rgb(palette.border))
            .body()
            .child(self.header(palette, cx))
            .child(self.tray_view(palette, cx))
            .child(
                div()
                    .id("assistant-turns")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(S3))
                    .py(px(S3))
                    .child(body),
            )
            .child(self.footer(palette, window, cx))
    }
}

impl Assistant {
    fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        // What it may do here, in a few words: the footer says the rest.
        let does = match self.rules.as_ref() {
            Some(rules) if rules.access == AiAccess::DraftWrites && rules.reads().is_some() => {
                "Reads and explains. Writes wait for you."
            }
            Some(rules) if rules.reads().is_none() => "Explains and writes SQL. Runs nothing.",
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
                    .tooltip(tip("Open the conversation as a tab", None, self.appearance))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::Expand))),
            )
            .child(
                icon_button("assistant-new", Icon::Plus, palette.muted, palette)
                    .tooltip(tip("New conversation", None, self.appearance))
                    .on_click(cx.listener(|assistant, _, _, cx| assistant.forget(cx))),
            )
            .child(
                icon_button("assistant-close", Icon::Close, palette.muted, palette)
                    .tooltip(tip("Hide the assistant", None, self.appearance))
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
                            .pr(px(2.))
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
                                    .child(short(&chip.text)),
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
                starters(&self.tray)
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
        let scope = self.place.as_ref().map_or("", |place| &*place.label);
        let model = self
            .rules
            .as_ref()
            .and_then(|rules| rules.model.as_deref())
            .map_or("No model set up", |model| {
                model.split_once('/').map_or(model, |(_, name)| name)
            });
        // Who the AI's reads run as: its own login, or the person's.
        let as_who = self
            .rules
            .as_ref()
            .and_then(|rules| rules.login.as_ref())
            .map_or("your login", |login| &*login.role);
        div()
            .flex_none()
            .px(px(S3))
            .py(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1 + 2.))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(S2))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(div().truncate().child(format!("{scope} · as {as_who}")))
                    .child(
                        div()
                            .flex_none()
                            .child(SharedString::from(model.to_owned())),
                    ),
            )
            .children(self.waiting_line(palette, cx))
            .children(self.budget_line(palette))
            .children(self.too_long.map(|chars| {
                div()
                    .caption()
                    .text_color(rgb(palette.danger))
                    .child(format!(
                        "{chars} characters is too long to send (up to {}). Put long SQL in a query tab: the assistant sees it there.",
                        super::QUESTION_CHARS
                    ))
            }))
            .child(self.composer_box(palette, window, cx))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(promise(self.rules.as_ref())),
            )
    }

    /// The question box: the text, growing with it, and beside its last
    /// line the send button (Stop instead while an answer is written and
    /// nothing is typed).
    fn composer_box(&self, palette: &Palette, window: &Window, cx: &Context<Self>) -> Div {
        let focus = self.focus_handle(cx);
        let focused = focus.is_focused(window);
        let typed = !self.composer.read(cx).text().trim().is_empty();
        let stop = self.busy() && !typed;
        let (fill, ink, words) = if stop {
            (palette.work_text, palette.work, "Stop the answer")
        } else if typed {
            (palette.accent, palette.on_accent, "Ask (↵) · new line ⇧↵")
        } else {
            (palette.chip, palette.muted, "Type a question to ask it")
        };
        let button = div()
            .id("assistant-send")
            .flex_none()
            .size(px(26.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(fill))
            .when(stop || typed, Styled::cursor_pointer)
            .tooltip(tip(words, None, self.appearance))
            .child(icon(
                if stop { Icon::Stop } else { Icon::ArrowUp },
                ICON_SMALL,
                ink,
            ))
            .on_click(cx.listener(move |assistant, _, _, cx| {
                if stop {
                    assistant.stop(cx);
                } else {
                    assistant.submit(cx);
                }
            }));
        div()
            .flex()
            .items_end()
            .gap(px(S2))
            .pl(px(S3))
            .pr(px(S1 + 2.))
            .py(px(S1 + 2.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(if focused {
                palette.accent
            } else {
                palette.strong
            }))
            .bg(rgb(if focused { palette.work } else { palette.input }))
            .when(focused, |d| {
                d.shadow(vec![gpui::BoxShadow {
                    inset: false,
                    color: gpui::rgba(palette.focus).into(),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                }])
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py(px(2.))
                    .child(self.composer.clone()),
            )
            .child(button)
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
            |secs| format!("Answering, {secs} s."),
        );
        let status = match (self.busy(), queued) {
            (true, Some(_)) => {
                format!("{answering} Your next question is asked after this answer.")
            }
            (true, None) => format!("{answering} Type your next question: it waits for this one."),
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
                        .py(px(2.))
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
                                .tooltip(tip("Don't ask it", None, self.appearance))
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
        None if rules.privacy.sample_rows == 0 => {
            "Rows are never sent from this connection, so it only writes SQL; you run it."
                .to_owned()
        }
        None => {
            "Suggest only: it writes SQL; you run it. Change it in Settings › AI access.".to_owned()
        }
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
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .self_end()
                .max_w(px(300.))
                .px(px(S3))
                .py(px(S1 + 2.))
                .rounded(px(RADIUS))
                .bg(rgb(palette.chip))
                .child(turn.question.to_string()),
        )
        .when(!turn.trace.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(turn.trace.iter().map(|trace| {
                        let row = trace_row(trace, palette);
                        match trace {
                            // The thread tab shows each statement whole.
                            Trace::Ran { sql, .. } if wide => {
                                div().flex().flex_col().gap(px(2.)).child(row).child(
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
                    })),
            )
        })
        .children(
            assistant
                .pending()
                .filter(|pending| pending.turn == turn.id)
                .map(|pending| timing_card(assistant, this, &pending.sql, palette)),
        )
        .children(
            parts
                .into_iter()
                .enumerate()
                .map(|(part, piece)| match piece {
                    Part::Text(text) if part == last => words_view(text, offered, palette),
                    Part::Text(text) => words_view(text, 0, palette),
                    Part::Sql(sql) if assistant.awaits_approval(sql) && turn.earlier => div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .child(sql_block(this, (index, part), sql, assistant.target(), palette))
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
                        sql_block(this, (index, part), sql, assistant.target(), palette)
                    }
                    // A link that leads nowhere here shows nothing.
                    Part::Go(place) => match assistant.going(place) {
                        Some(going) => go_button(this, (index, part), going, &place, palette),
                        None => div(),
                    },
                }),
        )
        .when(!turn.streaming.is_empty(), |d| {
            d.children(streaming_view(&turn.streaming, palette))
        })
        .when(offered > 0, |d| {
            d.child(choice_buttons(this, &turn.answer, palette))
        })
        .child(state_view(
            turn,
            queries,
            palette,
            this,
            index + 1 == assistant.turns.len(),
        ))
}

/// The words of the step being answered, as they arrive: drawn as the
/// answer will be, except that SQL is shown and offers nothing until it
/// is whole.
fn streaming_view<'a>(streaming: &'a str, palette: &'a Palette) -> impl Iterator<Item = Div> + 'a {
    sequelizer_context::parts(streaming)
        .into_iter()
        .map(move |part| match part {
            Part::Text(text) => words_view(text, 0, palette),
            Part::Sql(sql) => div()
                .px(px(S2))
                .py(px(S2))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .small()
                .mono()
                .child(sql.to_owned()),
            Part::Go(_) => div(),
        })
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
                let (plain, _, _) = marked(choice);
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

/// An answer's words, block by block: headings, lists, quotes, tables
/// and paragraphs, each drawn as the panel draws such things; without the
/// last `unsaid` blocks, which are drawn as buttons instead.
fn words_view(text: &str, unsaid: usize, palette: &Palette) -> Div {
    let blocks = sequelizer_context::blocks(text);
    let said = blocks.len().saturating_sub(unsaid);
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .children(blocks.into_iter().take(said).map(|block| {
            match block {
                Block::Heading(words) => div().semibold().child(prose(words, palette)),
                Block::Paragraph(lines) => div().child(prose(&lines.join(" "), palette)),
                Block::Bullet(item) => list_item("•".to_owned(), item, palette),
                Block::Numbered(number, item) => list_item(format!("{number}."), item, palette),
                Block::Quote(words) => div()
                    .pl(px(S2))
                    .border_l_2()
                    .border_color(rgb(palette.border))
                    .text_color(rgb(palette.muted))
                    .child(prose(words, palette)),
                Block::Table(rows) => table_view(&rows, palette),
            }
        }))
}

/// One list item: its marker in a narrow column, the item beside it,
/// wrapping under itself.
fn list_item(marker: String, item: &str, palette: &Palette) -> Div {
    div()
        .flex()
        .gap(px(S1 + 2.))
        .child(
            div()
                .flex_none()
                .min_w(px(14.))
                .text_color(rgb(palette.muted))
                .tabular()
                .child(marker),
        )
        .child(div().flex_1().min_w_0().child(prose(item, palette)))
}

/// A small table in an answer: the header row semibold, columns sharing
/// the width, scrolling sideways when they don't fit.
fn table_view(rows: &[Vec<&str>], palette: &Palette) -> Div {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    div()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .overflow_hidden()
        .small()
        .children(rows.iter().enumerate().map(|(at, row)| {
            div()
                .flex()
                .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
                .when(at == 0, |d| d.semibold().bg(rgb(palette.stripe)))
                .children((0..columns).map(|column| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(S2))
                        .py(px(2.))
                        .child(prose(row.get(column).copied().unwrap_or_default(), palette))
                }))
        }))
}

/// Words with markdown's marks taken out: **bold** drawn semibold, and
/// what was in backticks (a table, a column) set off as code.
fn prose(text: &str, palette: &Palette) -> StyledText {
    let (plain, code, bold) = marked(text);
    let code_style = HighlightStyle {
        color: Some(rgb(palette.accent).into()),
        background_color: Some(rgb(palette.chip).into()),
        ..HighlightStyle::default()
    };
    let bold_style = HighlightStyle {
        font_weight: Some(crate::theme::ty::SEMIBOLD),
        ..HighlightStyle::default()
    };
    // Highlights go in order of where they start, as StyledText wants.
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = code
        .into_iter()
        .map(|range| (range, code_style))
        .chain(bold.into_iter().map(|range| (range, bold_style)))
        .collect();
    highlights.sort_by_key(|(range, _)| range.start);
    StyledText::new(plain).with_highlights(highlights)
}

/// `text` without its marks, the byte ranges of the result that were
/// `code`, and those that were **bold**. A mark left open is kept as
/// written; `**` inside code is code.
fn marked(text: &str) -> (String, Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut plain = String::with_capacity(text.len());
    let (mut code, mut bold) = (Vec::new(), Vec::new());
    // Where an open mark starts: in `plain`, and in `text`.
    let mut code_at: Option<(usize, usize)> = None;
    let mut bold_at: Option<(usize, usize)> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            match code_at.take() {
                Some((start, _)) => code.push(start..plain.len()),
                None => code_at = Some((plain.len(), text.len() - rest.len())),
            }
            rest = rest.get(1..).unwrap_or_default();
        } else if code_at.is_none() && rest.starts_with("**") {
            match bold_at.take() {
                Some((start, _)) => bold.push(start..plain.len()),
                None => bold_at = Some((plain.len(), text.len() - rest.len())),
            }
            rest = rest.get(2..).unwrap_or_default();
        } else {
            plain.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        }
    }
    // A mark left open: the text from it on is put back as written.
    let open = [code_at, bold_at]
        .into_iter()
        .flatten()
        .min_by_key(|(at, _)| *at);
    if let Some((at, from)) = open {
        plain.truncate(at);
        plain.push_str(text.get(from..).unwrap_or_default());
        code.retain(|range| range.end <= at);
        bold.retain(|range| range.end <= at);
    }
    (plain, code, bold)
}

fn trace_row(trace: &Trace, palette: &Palette) -> Div {
    let row = div()
        .flex()
        .items_center()
        .gap(px(S1 + 2.))
        .small()
        .text_color(rgb(palette.muted));
    match trace {
        Trace::Remembered { table, note } => row
            .child(icon(Icon::Bookmark, ICON_SMALL, palette.accent))
            .child(div().flex_none().mono().child("knew"))
            .child(div().min_w_0().truncate().child(format!("{table}: {note}"))),
        Trace::Looked { tool, what } => row
            .child(icon(Icon::Database, ICON_SMALL, palette.muted))
            .child(div().flex_none().mono().child(*tool))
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

/// SQL the model wrote for the person: never run by the assistant.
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

fn sql_block(
    this: &WeakEntity<Assistant>,
    id: (usize, usize),
    sql: &str,
    target: Option<u32>,
    palette: &Palette,
) -> Div {
    let applier = WeakEntity::clone(this);
    let this = WeakEntity::clone(this);
    // Each button's handler owns the text it sends.
    let (open, copy, apply): (Box<str>, String, Box<str>) =
        (sql.into(), sql.to_owned(), sql.into());
    let ids = (id.0 * 1_000 + id.1, id.0 * 1_000 + id.1 + 500);
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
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
                .child(
                    div()
                        .flex_1()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("SQL · draft, not run"),
                )
                .children(target.map(|number| {
                    Button::new(("add-sql", ids.0), format!("Add to Query {number}"))
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            let apply = apply.clone();
                            applier
                                .update(cx, |_, cx| cx.emit(AssistantEvent::AddSql(apply)))
                                .ok();
                        })
                }))
                .child(
                    Button::new(
                        ("open-sql", ids.0),
                        if target.is_some() {
                            "New tab"
                        } else {
                            "Open in editor"
                        },
                    )
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        let open = open.clone();
                        this.update(cx, |_, cx| cx.emit(AssistantEvent::OpenSql(open)))
                            .ok();
                    }),
                )
                .child(
                    Button::new(("copy-sql", ids.1), "Copy")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }),
                ),
        )
        .child(
            div()
                .px(px(S2))
                .py(px(S2))
                .small()
                .mono()
                .child(sql.to_owned()),
        )
}

/// The model wants to run a query to time it: the person allows it once,
/// for the rest of the thread, or not.
fn timing_card(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    sql: &str,
    palette: &Palette,
) -> Div {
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
                .child("The assistant wants to run a query for real"),
        )
        .child(
            div()
                .px(px(S2))
                .pt(px(S2))
                .small()
                .child(format!(
                    "explain_analyze runs the query below on {database} to time each step: read-only, rolled back, stopped after {} s. Only its plan comes back.",
                    Limits::default().statement_timeout.as_secs()
                )),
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
                .items_center()
                .gap(px(S1))
                .child(button("timing-once", "Allow once", Kind::Primary, Decision::Once))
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
    newest: bool,
) -> Div {
    let quiet = div().caption().text_color(rgb(palette.muted));
    match &turn.state {
        State::Working(doing) => quiet.child(*doing),
        State::Stopped(why) => quiet.child(why.to_string()),
        State::Done => quiet.child(source_line(turn, queries)),
        State::Failed { trouble, settings } => {
            failure_view(trouble, *settings, palette, this, newest)
        }
    }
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
    let again = newest && trouble.cause.passing();
    let afresh = newest && trouble.cause == sequelizer_ai::Cause::TooLong;
    let (on_again, on_afresh) = (this.clone(), this.clone());
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .p(px(S2))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.danger))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                .child(
                    div()
                        .semibold()
                        .child(headline.map_or_else(|| trouble.said.to_string(), str::to_owned)),
                ),
        )
        .when(!trouble.fix.is_empty(), |d| {
            d.child(div().small().child(trouble.fix.to_string()))
        })
        .when(headline.is_some() && !trouble.said.is_empty(), |d| {
            d.child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(trouble.said.to_string()),
            )
        })
        .when(settings.is_some() || again || afresh, |d| {
            d.child(
                div()
                    .flex()
                    .gap(px(S2))
                    .when(again, |row| {
                        row.child(
                            Button::new("assistant-again", "Try again")
                                .small()
                                .render(palette)
                                .on_click(move |_, _, cx| {
                                    on_again.update(cx, Assistant::try_again).ok();
                                }),
                        )
                    })
                    .when(afresh, |row| {
                        row.child(
                            Button::new("assistant-afresh", "New conversation")
                                .small()
                                .render(palette)
                                .on_click(move |_, _, cx| {
                                    on_afresh.update(cx, Assistant::forget).ok();
                                }),
                        )
                    })
                    .children(settings.map(|page| {
                        Button::new("assistant-settings", super::settings_words(page))
                            .kind(Kind::Secondary)
                            .small()
                            .render(palette)
                            .on_click(move |_, _, cx| {
                                cx.defer(move |cx| windows::show_settings(page, cx).detach());
                            })
                    })),
            )
        })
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
    let tokens = turn
        .spend
        .input_tokens
        .unwrap_or(0)
        .saturating_add(turn.spend.output_tokens.unwrap_or(0));
    let cost = turn
        .spend
        .cost_usd
        .map_or_else(String::new, |cost| format!(" · ${cost:.3}"));
    format!(
        "From {ran} · {model} · {} tokens{cost}",
        units::compact(tokens)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_are_cut_and_flattened() {
        assert_eq!(short("select *\n  from t"), "select * from t");
    }

    #[test]
    fn backticks_become_code() {
        let (plain, code, bold) = marked("read of `public.orders`, by **status**");
        assert_eq!(plain, "read of public.orders, by status");
        assert_eq!(code, vec![Range { start: 8, end: 21 }]);
        assert_eq!(bold, vec![Range { start: 26, end: 32 }]);
        // An unclosed one is left as written.
        assert_eq!(marked("a `b").0, "a `b");
        assert_eq!(marked("a `b").1, Vec::<Range<usize>>::new());
        assert_eq!(marked("a **b").0, "a **b");
        // `**` inside code is code.
        let (plain, code, bold) = marked("`a**b` and é**x**");
        assert_eq!(plain, "a**b and éx");
        assert_eq!(code, vec![Range { start: 0, end: 4 }]);
        assert_eq!(bold, vec![Range { start: 11, end: 12 }]);
        assert_eq!(short(&"x".repeat(60)).chars().count(), CHIP_CHARS + 1);
    }
}
