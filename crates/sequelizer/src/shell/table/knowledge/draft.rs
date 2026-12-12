//! "Draft with AI" on the Knowledge tab: the card before anything is sent
//! (what is read, where from, as whom, about how much), the travel warning
//! when values from one environment shape the text every environment
//! shares, and the draft kept as a proposal for the person to keep or
//! undo a change at a time.

use std::time::SystemTime;

use gpui::{Context, Div, ParentElement as _, SharedString, Styled as _, div, prelude::*, px, rgb};
use sequelizer_context::Table;
use sequelizer_context::knowledge::{self, DraftFrom};
use sequelizer_engine::{AiAccess, Personal, Protection};
use sequelizer_store::Proposal;

use super::{Drafting, KnowledgeEvent, KnowledgeView, Ready, bar, card};
use crate::shell::assistant::draft::{DraftAsk, Drafted};
use crate::theme::Palette;
use crate::theme::size::{S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};

/// Rows a draft reads at most; the assistant reads no more.
const ROWS: u16 = 20;

/// Where a draft learns from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum From {
    Catalog,
    Values,
}

impl KnowledgeView {
    /// Shows the card before a draft: from the catalog alone unless this
    /// environment's values may be read and it isn't protected.
    pub(super) fn choose_draft(&mut self, cx: &mut Context<Self>) {
        let values = self.values_allowed().is_ok() && !self.protected();
        self.drafting = Some(Drafting::Choosing { values });
        cx.notify();
    }

    fn protected(&self) -> bool {
        self.scope
            .environment
            .as_ref()
            .is_none_or(|e| e.protection == Protection::Protected)
    }

    /// Whether sample rows may be read here, and if not, why.
    fn values_allowed(&self) -> Result<u16, &'static str> {
        if self.scope.access == AiAccess::SuggestOnly {
            return Err("The AI may not read rows on this connection (Settings › AI access).");
        }
        let rows = self
            .ready()
            .and_then(|ready| ready.ai.as_ref())
            .map_or(0, |ai| ai.privacy.sample_rows);
        if rows == 0 {
            return Err("This connection sends no data values to the AI (Settings › AI privacy).");
        }
        Ok(rows.min(ROWS))
    }

    /// What the assistant is asked to draft.
    pub(in crate::shell) fn draft_ask(&self) -> Option<DraftAsk> {
        let Some(Drafting::Working { values, note }) = &self.drafting else {
            return None;
        };
        let text = self.text();
        Some(DraftAsk {
            // The assistant's task owns its copy of the columns.
            table: self.table.clone()?,
            current: (!text.trim().is_empty()).then(|| text.into()),
            values: *values,
            // The assistant's task owns its copy of the words.
            note: note.clone(),
        })
    }

    pub(super) fn start_draft(&mut self, values: bool, cx: &mut Context<Self>) {
        self.drafting = Some(Drafting::Working { values, note: None });
        cx.emit(KnowledgeEvent::Draft);
        cx.notify();
    }

    /// The draft came back: kept as the proposal waiting for the person,
    /// or why there is none.
    pub(in crate::shell) fn drafted(&mut self, drafted: Drafted, cx: &mut Context<Self>) {
        let (values, note) = match &self.drafting {
            // The proposal's own copy of what was said.
            Some(Drafting::Working { values, note }) => (*values, note.clone()),
            _ => (false, None),
        };
        let text = match drafted {
            Ok(text) => text,
            Err(trouble) => {
                self.drafting = Some(Drafting::Failed {
                    said: SharedString::from(trouble.said.into_string()),
                    fix: SharedString::from(trouble.fix.into_string()),
                });
                cx.notify();
                return;
            }
        };
        let base = self.ready().and_then(|r| r.current.as_ref()).map(|c| c.id);
        let why: Box<str> = match (note, values, self.scope.environment.as_ref()) {
            (Some(note), _, _) => format!("From your note: \u{201c}{note}\u{201d}").into(),
            (None, true, Some(e)) => {
                format!("Drafted by the AI from the catalog and {}'s rows", e.name).into()
            }
            _ => "Drafted by the AI from the catalog".into(),
        };
        let proposal = Proposal {
            base,
            text,
            why,
            at: SystemTime::now(),
        };
        let asking = self.ask(cx, move |store, scope, name| {
            store.propose_knowledge(scope, Some(name), &proposal)
        });
        cx.spawn(async move |view, cx| {
            let kept = asking.await;
            view.update(cx, |view, cx| {
                view.drafting = None;
                if let Some(Err(error)) = kept {
                    view.failed = Some(error.to_string().into());
                }
                view.load(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn draft_card(
        &self,
        drafting: &Drafting,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let (values, working) = match drafting {
            Drafting::Choosing { values } => (*values, false),
            Drafting::Working { values, .. } => (*values, true),
            Drafting::Failed { said, fix } => return Self::draft_failed(said, fix, palette, cx),
        };
        let here = self
            .scope
            .environment
            .as_ref()
            .map_or_else(|| "this connection".to_owned(), |e| e.name.to_string());
        let allowed = self.values_allowed();
        let picked = if values { From::Values } else { From::Catalog };
        let choices = [
            (From::Catalog, "The catalog only".to_owned(), None),
            (From::Values, format!("Also {here}'s rows"), None),
        ];
        let column = div().flex().flex_col().gap(px(S3));
        card(palette)
            .min_w_0()
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .semibold()
                    .child(format!("Draft {} with AI", self.name.table)),
            )
            .child(div().text_color(rgb(palette.muted)).child(
                "One text serves every environment of this database. Nothing is kept until you keep it, a change at a time.",
            ))
            .child(segmented(
                palette,
                "draft-from",
                choices,
                picked,
                cx,
                |view: &mut Self, from, _, cx| {
                    if from == From::Values && view.values_allowed().is_err() {
                        return;
                    }
                    view.drafting = Some(Drafting::Choosing {
                        values: from == From::Values,
                    });
                    cx.notify();
                },
            ))
            .child(column.children(self.draft_facts(values, &here, ready, palette)))
            .children(self.travel_warning(values, &here, ready, palette))
            .children(
                allowed
                    .err()
                    .map(|why| div().small().text_color(rgb(palette.muted)).child(why)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("draft-go", if working { "Drafting…" } else { "Draft" })
                            .kind(Kind::Primary)
                            .disabled(working)
                            .render(palette)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !working {
                                    view.start_draft(values, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("draft-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.drafting = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// What will be read, as whom, and about how much is sent.
    fn draft_facts(&self, values: bool, here: &str, ready: &Ready, palette: &Palette) -> Vec<Div> {
        let Some(table) = self.table.as_ref() else {
            return vec![fact(
                "Read",
                "The table's columns aren't read yet.".to_owned(),
                palette,
            )];
        };
        let rows = self.values_allowed().unwrap_or(0);
        let personal = ready
            .ai
            .as_ref()
            .map_or(Personal::Never, |ai| ai.privacy.personal);
        let read = if values {
            format!(
                "{} columns, keys and comments of {}, and up to {rows} of its rows on {here}, in a read-only session; personal columns {}.",
                table.columns.len(),
                table.name,
                match personal {
                    Personal::Never => "left out",
                    Personal::Redacted => "redacted",
                    Personal::Sent => "sent as they are (AI privacy allows it)",
                }
            )
        } else {
            format!(
                "{} columns, keys and comments of {}, from the catalog already read. No rows.",
                table.columns.len(),
                table.name
            )
        };
        let login = ready
            .ai
            .as_ref()
            .and_then(|ai| ai.login.as_ref())
            .map_or_else(
                || "Your login".to_owned(),
                |login| format!("The AI's own login, {}", login.role),
            );
        let tokens = estimate(table, self.text(), values.then_some(rows));
        vec![
            fact("Reads", read, palette),
            fact(
                "As",
                if values {
                    format!("{login}, read-only, audited")
                } else {
                    "Nothing is read from the database".to_owned()
                },
                palette,
            ),
            fact(
                "Sends",
                format!(
                    "One request of about {} tokens to your answers model",
                    crate::units::compact(tokens)
                ),
                palette,
            ),
        ]
    }

    /// Values learned on one environment go into the text every other
    /// one shares: said before it happens, naming where they will go.
    fn travel_warning(
        &self,
        values: bool,
        here: &str,
        ready: &Ready,
        palette: &Palette,
    ) -> Option<Div> {
        if !values {
            return self.protected().then(|| {
                let shared = ready
                    .elsewhere
                    .iter()
                    .find(|e| e.environment.protection != Protection::Protected)?;
                Some(div().small().text_color(rgb(palette.muted)).child(format!(
                    "{here}'s rows stay out. For a draft that learns from values, open {}'s window and draft there: its rows, the same text.",
                    shared.environment.name
                )))
            })?;
        }
        let protected: Vec<&str> = ready
            .elsewhere
            .iter()
            .filter(|e| e.environment.protection == Protection::Protected)
            .map(|e| &*e.environment.name)
            .collect();
        if protected.is_empty() {
            return None;
        }
        Some(
            bar(palette, palette.pending, palette.warning).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().semibold().child(format!(
                        "What it learns from {here}'s rows travels to {}",
                        protected.join(" and ")
                    )))
                    .child(div().small().child(
                        "The text is one for the whole database. It never copies a value that names a person, but codes, units and examples from these rows may end up in it.",
                    )),
            ),
        )
    }

    fn draft_failed(
        said: &SharedString,
        fix: &SharedString,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        card(palette)
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .semibold()
                    .text_color(rgb(palette.danger))
                    .child(said.clone()),
            )
            .child(div().text_color(rgb(palette.muted)).child(fix.clone()))
            .child(
                div().flex().gap(px(S2)).child(
                    Button::new("draft-again", "Back")
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.choose_draft(cx))),
                ),
            )
    }
}

fn fact(label: &'static str, text: String, palette: &Palette) -> Div {
    div()
        .flex()
        .gap(px(S3))
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().small().child(text))
}

/// About how many tokens a draft sends: the preamble, and the rows at a
/// guessed eight tokens a value.
fn estimate(table: &Table, current: &str, rows: Option<u16>) -> u64 {
    let preamble = knowledge::draft_preamble(&DraftFrom {
        table,
        current: Some(current),
        samples: None,
        environment: None,
        note: None,
    });
    let base = u64::try_from(knowledge::tokens(&preamble)).unwrap_or(u64::MAX);
    let values = rows.map_or(0, |rows| {
        u64::from(rows) * u64::try_from(table.columns.len()).unwrap_or(u64::MAX) * 8
    });
    base.saturating_add(values)
}
