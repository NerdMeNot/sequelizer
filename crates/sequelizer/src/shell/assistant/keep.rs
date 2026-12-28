//! "Keep this for next time?": after a person corrects an answer (a
//! question that follows another in the same thread), it offers to
//! keep their words as a warning in the table's facts, on the columns
//! they name, cut to one line. The words are theirs, not learned from
//! data, and go to every environment of the database, which the offer says
//! before anything is kept. A table still described in prose (from before
//! facts) gets the line under Watch out for, as it did.

use std::time::SystemTime;

use gpui::{
    Context, Div, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    WeakEntity, div, px, rgb,
};
use sequelizer_context::facts::{self, Facts, Watch};
use sequelizer_context::{Name, Table};
use sequelizer_context::{knowledge, renamed};
use sequelizer_store::{Scope, Write};

use super::{Assistant, State, Trace, Turn};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// Where a kept correction goes in the text.
const HEADING: &str = "## Watch out for";

/// What became of the offer on one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    Declined,
    Keeping,
    Kept,
    Failed(SharedString),
}

impl Assistant {
    /// The table a correction on turn `index` is about: one whose text went
    /// with it or the answer before, else one the question names.
    fn corrected_table(&self, index: usize) -> Option<&Table> {
        let turn = self.turns.get(index)?;
        let earlier = index.checked_sub(1).and_then(|at| self.turns.get(at));
        let remembered = [Some(turn), earlier]
            .into_iter()
            .flatten()
            .flat_map(|t| t.trace.iter())
            .find_map(|trace| match trace {
                Trace::Remembered { table, .. } => Some(table),
                _ => None,
            });
        let tables = self.catalog.tables();
        if let Some(name) = remembered {
            return tables.iter().find(|t| t.name.table == *name);
        }
        let words = turn.question.to_lowercase();
        tables.iter().find(|t| {
            words
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                .any(|word| word == &*t.name.table || word == t.name.to_string())
        })
    }

    /// Whether turn `index` offers to keep its question, and for which
    /// table: a finished follow-up of this session, not yet answered.
    pub(super) fn keep_offer(&self, index: usize, turn: &Turn) -> Option<&Table> {
        // SQL of their own corrects nothing in words.
        if !follow_up(index, turn) || self.place.is_none() || turn.own.is_some() {
            return None;
        }
        self.corrected_table(index)
    }

    fn settle(&mut self, turn: u64, kept: Offer, cx: &mut Context<Self>) {
        self.kept.retain(|(id, _)| *id != turn);
        self.kept.push((turn, kept));
        cx.notify();
    }

    /// `SEQUELIZER_DEV_KEEP=1` presses Keep on the newest turn's offer, as
    /// soon as it finishes.
    pub(super) fn dev_keep(&mut self, cx: &mut Context<Self>) {
        if crate::switches::var_os("SEQUELIZER_DEV_KEEP").is_none() {
            return;
        }
        let Some(index) = self.turns.len().checked_sub(1) else {
            return;
        };
        let offer = self
            .turns
            .get(index)
            .and_then(|turn| Some((turn.id, self.keep_offer(index, turn)?)));
        // The job's own copy of the columns, as the button's click has.
        if let Some((id, table)) = offer.map(|(id, table)| (id, table.clone())) {
            self.keep(id, table, cx);
        }
    }

    /// Adds the question of `turn` to `name`'s text, as the person's own.
    fn keep(&mut self, turn: u64, table: Table, cx: &mut Context<Self>) {
        let (Some(place), Some(asked)) = (
            self.place.as_ref(),
            self.turns.iter().find(|t| t.id == turn),
        ) else {
            return;
        };
        // The store's job owns its copy of the words.
        let line = asked.question.trim().to_owned();
        // Owned by the store's job.
        let (label, database) = place.knowledge.clone();
        let asking = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            let name: &Name = &table.name;
            let before = store
                .knowledge(scope, Some(name))?
                .map_or_default(|known| known.text);
            let kept = if before.trim().is_empty() {
                Watch::from_words(&line, &table)
                    .map(|watch| Facts::default().with_watch(watch).to_yaml())
            } else if facts::is_facts(&before) {
                // Facts that don't read are left as they are, never replaced.
                facts::read_table(&before)
                    .ok()
                    .zip(Watch::from_words(&line, &table))
                    .map(|(today, watch)| {
                        let said = renamed::here(&today, &table).with_watch(watch);
                        renamed::kept(&today, &said).to_yaml()
                    })
            } else {
                Some(knowledge::with_line(&before, HEADING, &line))
            };
            let Some(text) = kept else {
                return Ok(None);
            };
            let shape = knowledge::shape(&table);
            let at = SystemTime::now();
            let id = crate::shell::meaning::waiting::write(
                store,
                scope,
                Some(name),
                Write {
                    text: &text,
                    shape: Some(&shape),
                    by_ai: false,
                    what: "You kept a correction from a conversation",
                    at,
                },
            )?;
            // Where the new warning came from.
            if let Ok(after) = facts::read_table(&text) {
                let before = facts::read_table(&before).unwrap_or_default();
                crate::shell::meaning::kept::note_written(
                    store, scope, name, &before, &after, false, at,
                )?;
            }
            Ok::<_, sequelizer_store::Error>(Some(id))
        });
        self.settle(turn, Offer::Keeping, cx);
        cx.spawn(async move |this, cx| {
            let kept = match asking.await {
                Some(Ok(Some(_))) => Offer::Kept,
                Some(Ok(None)) => Offer::Failed(
                    "the table's facts couldn't be read, so nothing was added to them".into(),
                ),
                Some(Err(error)) => Offer::Failed(error.to_string().into()),
                None => Offer::Failed("Sequelizer's own file isn't open.".into()),
            };
            this.update(cx, |assistant, cx| {
                assistant.settle(turn, kept, cx);
                // What the assistant knows changed: the next question
                // reads it again.
                assistant.refresh(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// The offer under an answer, or what became of it.
pub(super) fn keep_card(
    assistant: &Assistant,
    this: &WeakEntity<Assistant>,
    turn: &Turn,
    table: &Table,
    palette: &Palette,
) -> Div {
    let database = assistant
        .place
        .as_ref()
        .and_then(|p| p.saved.as_ref())
        .map_or_else(|| "this database".to_owned(), |s| s.group.name.to_string());
    let shell = div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .px(px(S3))
        .py(px(S2))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work));
    let state = assistant
        .kept
        .iter()
        .find(|(id, _)| *id == turn.id)
        .map(|(_, kept)| kept);
    match state {
        Some(Offer::Kept) => {
            return shell.child(div().small().text_color(rgb(palette.muted)).child(format!(
                "Kept on {}, under Watch out for. Every environment of {database} has it now.",
                table.name.table
            )));
        }
        Some(Offer::Declined) => return div(),
        Some(Offer::Failed(why)) => {
            return shell.child(
                div()
                    .small()
                    .text_color(rgb(palette.danger))
                    .child(format!("That wasn't kept: {why}")),
            );
        }
        Some(Offer::Keeping) | None => {}
    }
    let id = turn.id;
    let (keep, skip) = (this.clone(), this.clone());
    // The click's own copy of the columns, for the text's shape.
    let table_for_keep = table.clone();
    shell
        .child(div().small().semibold().child("Keep this for next time?"))
        .child(div().small().child(format!(
            "Adds a warning to {}'s facts, under Watch out for: “{}”",
            table.name.table,
            turn.question.trim()
        )))
        .child(div().caption().text_color(rgb(palette.muted)).child(format!(
            "It comes from your correction, not from data, and goes with questions on every environment of {database}."
        )))
        .child(
            div()
                .flex()
                .gap(px(S2))
                .pt(px(S1))
                .child(
                    Button::new(("keep-correction", id), "Keep")
                        .kind(Kind::Primary)
                        .small()
                        .disabled(matches!(state, Some(Offer::Keeping)))
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            let table = table_for_keep.clone();
                            keep.update(cx, |assistant, cx| assistant.keep(id, table, cx)).ok();
                        }),
                )
                .child(
                    Button::new(("skip-correction", id), "Not now")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            skip.update(cx, |assistant, cx| assistant.settle(id, Offer::Declined, cx))
                                .ok();
                        }),
                ),
        )
}

/// A finished follow-up of this session, in words: a question for figures
/// asks something new, it corrects nothing.
fn follow_up(index: usize, turn: &Turn) -> bool {
    // What it said is so was kept already.
    let kept = turn.told.is_some() || turn.against.is_some();
    index > 0 && !kept && !turn.earlier && matches!(turn.state, State::Done) && turn.ask.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_follow_up_in_words_may_correct() {
        let mut turn = Turn::new(2, "No, refunded orders don't count");
        turn.state = State::Done;
        assert!(follow_up(1, &turn));
        assert!(!follow_up(0, &turn));
        turn.ask = Some(super::super::ask::Asking::new());
        assert!(!follow_up(1, &turn));
    }
}
