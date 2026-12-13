//! Teach me (U7): up to ten short questions where answers guess most,
//! weakest tables first, a failed check before anything. Yes, No, or
//! Something else… in the person's words; each answer is kept at once as
//! facts the person told, and never asked again. Nothing is sent.

use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Entity, ParentElement, Styled, Subscription, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::atlas::{
    self, AT_MOST, Answer, Asked, Check, Mark, Question, Source, merged, without,
};
use sequelizer_context::facts;

use super::data::{self, Ready};
use super::{AtlasView, Page, tint};
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The questions asked this time, and where the person is.
pub(super) struct Interview {
    questions: Vec<Question>,
    at: usize,
    /// How many were answered (not skipped).
    answered: usize,
    /// Something else…: the person's words.
    pub(super) said: Entity<TextField>,
    typing: bool,
    _said_events: Subscription,
}

impl AtlasView {
    /// Starts Teach me on `tables` (every table when `None`).
    pub(super) fn teach(&mut self, tables: Option<Vec<Name>>, cx: &mut Context<Self>) {
        let Some(ready) = self.ready() else {
            self.page = Page::Interview;
            return;
        };
        let Some(catalog) = ready.catalog.as_ref() else {
            return;
        };
        let left = ready.left_out();
        let tables = tables.unwrap_or_else(|| {
            catalog
                .tables()
                .iter()
                .filter(|t| !left.contains(&&*t.name.schema))
                .map(|t| t.name.clone())
                .collect()
        });
        let questions = atlas::questions(
            &tables,
            catalog,
            |n| ready.facts.get(n),
            &ready.ledger,
            &ready.understanding,
        );
        let appearance = self.appearance;
        let said = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("In your words: 1 draft, 2 sent, 3 paid")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&said, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed => cx.notify(),
            FieldEvent::Submit => view.answer_said(cx),
        });
        self.interview = Some(Interview {
            questions,
            at: 0,
            answered: 0,
            said,
            typing: false,
            _said_events: events,
        });
        self.show(Page::Interview, cx);
    }

    fn answer_said(&mut self, cx: &mut Context<Self>) {
        let Some(interview) = &self.interview else {
            return;
        };
        let text = interview.said.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.answer(Answer::Said(text.into()), cx);
    }

    /// Keeps the answer to the question shown, then shows the next.
    pub(super) fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(interview) = &mut self.interview else {
            return;
        };
        let Some(question) = interview.questions.get(interview.at).cloned() else {
            return;
        };
        interview.at += 1;
        interview.answered += 1;
        interview.typing = false;
        interview
            .said
            .update(cx, |field, cx| field.set_text("", cx));
        let Some(ready) = self.ready() else {
            return;
        };
        let kept = ready.facts(&question.table).cloned().unwrap_or_default();
        let shape = ready
            .catalog
            .as_ref()
            .and_then(|c| c.get(&question.table))
            .map(sequelizer_context::knowledge::shape);
        let answered = atlas::answer(&question, &answer);
        let environment = self
            .place
            .environment
            .as_ref()
            .map_or_else(|| "here".into(), |e| Box::clone(&e.name));
        self.write(
            move |store, scope| {
                let at = SystemTime::now();
                let table = &question.table;
                // Asked once: never again, whatever the answer.
                store.mark_facts(
                    scope,
                    table,
                    &[(question.key(), Mark::new(Source::Told, at).by("you"))],
                )?;
                if let (Asked::Failed { field, .. }, Answer::Yes) = (&question.asked, &answer) {
                    let check = Check {
                        environment,
                        at,
                        ok: true,
                        note: "Confirmed by you".into(),
                    };
                    store.check_facts(scope, table, &[(field.key(), check)])?;
                    return Ok(());
                }
                let Some(answered) = answered else {
                    return Ok(());
                };
                let after = answered
                    .remove
                    .iter()
                    .fold(merged(&kept, &answered.add), |f, field| without(&f, field));
                if facts::changes(&kept, &after).is_empty() {
                    return Ok(());
                }
                let what = format!("You answered: {}", question.text);
                data::keep_facts(store, scope, table, shape.as_deref(), &after, &what, false)
            },
            cx,
        );
    }

    fn skip_question(&mut self, cx: &mut Context<Self>) {
        if let Some(interview) = &mut self.interview {
            interview.at += 1;
            interview.typing = false;
        }
        cx.notify();
    }

    /// What was kept, once every question is answered or skipped.
    fn finished(
        interview: &Interview,
        total: usize,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let line = match interview.answered {
            0 => "Nothing kept: every question was skipped.".to_owned(),
            1 => "1 answer kept as facts you told.".to_owned(),
            n => format!("{n} answers kept as facts you told."),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().title().child(if total == 0 {
                "Nothing to ask here: every column answers need is described."
            } else {
                "That's all for now."
            }))
            .child(div().text_color(rgb(palette.muted)).child(line))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("teach-map", "Back to the Map")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.show(Page::Map, cx))),
                    )
                    .child(
                        Button::new("teach-more", "Next, weakest first")
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.teach(None, cx))),
                    ),
            )
            .into_any_element()
    }

    /// One question, with its answers.
    fn asking(
        interview: &Interview,
        q: &Question,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let yes_or_no = q.asked.yes_or_no();
        let typing = interview.typing || !yes_or_no;
        let area = ready.area_of(&q.table).map(|a| a.name.to_string());
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .caption()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(match area {
                        Some(area) => format!("{area} · {}", q.table),
                        None => q.table.to_string(),
                    }),
            )
            .child(div().title().child(q.text.clone()))
            .children(q.why.as_ref().map(|why| {
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(why.clone())
            }))
            .when(typing, |d| {
                d.child(div().pt(px(S1)).child(interview.said.clone()))
            })
            .child(
                div()
                    .pt(px(S2))
                    .flex()
                    .gap(px(S2))
                    .when(yes_or_no && !interview.typing, |d| {
                        d.child(
                            Button::new("teach-yes", "Yes")
                                .kind(Kind::Primary)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.answer(Answer::Yes, cx);
                                })),
                        )
                        .child(
                            Button::new("teach-no", "No").render(palette).on_click(
                                cx.listener(|view, _, _, cx| view.answer(Answer::No, cx)),
                            ),
                        )
                        .child(
                            Button::new("teach-else", "Something else…")
                                .kind(Kind::Quiet)
                                .render(palette)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    if let Some(interview) = &mut view.interview {
                                        interview.typing = true;
                                        let focus = gpui::Focusable::focus_handle(
                                            interview.said.read(cx),
                                            cx,
                                        );
                                        window.focus(&focus, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(typing, |d| {
                        d.child(
                            Button::new("teach-keep", "Keep")
                                .kind(Kind::Primary)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.answer_said(cx))),
                        )
                    })
                    .child(
                        Button::new("teach-skip", "Skip")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.skip_question(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn interview_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(interview) = &self.interview else {
            return div()
                .p(px(S6))
                .text_color(rgb(palette.muted))
                .child("Working out what to ask…")
                .into_any_element();
        };
        let total = interview.questions.len().min(AT_MOST);
        let question = interview
            .questions
            .get(interview.at)
            .filter(|_| interview.at < total);
        let dots = (0..total).map(|i| {
            let color = match i.cmp(&interview.at) {
                std::cmp::Ordering::Less => rgb(palette.accent).into(),
                std::cmp::Ordering::Equal => tint(palette.accent, 0.45),
                std::cmp::Ordering::Greater => tint(palette.muted, 0.2),
            };
            div().size(px(8.)).rounded(px(4.)).bg(color)
        });
        let body = match question {
            None => Self::finished(interview, total, palette, cx),
            Some(q) => Self::asking(interview, q, ready, palette, cx),
        };
        div()
            .id("atlas-teach")
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().headline().child("Teach me"))
                    .child(
                        div()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(format!("Question {} of {total}", (interview.at + 1).min(total.max(1)))),
                    )
                    .child(div().flex().gap(px(S1)).children(dots))
                    .child(div().flex_1())
                    .child(
                        Button::new("teach-stop", "Stop here, keep my answers")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.interview = None;
                                view.show(Page::Map, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .max_w(px(680.))
                    .p(px(S4 + S2))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .child(body),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Weakest tables first, the most used of them before the rest. Each answer is kept at once; nothing is sent."),
            )
            .into_any_element()
    }
}
