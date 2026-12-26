//! The assistant's threads on disk: each finished turn is kept in
//! Sequelizer's own file (its question, the steps the AI took and its
//! answer, never the rows it saw), so a thread can be read again, from
//! Converse's list or the assistant's earlier ones, and continued.

use std::future::Future;
use std::time::SystemTime;

use gpui::Context;
use sequelizer_ai::{Conversation, Spend};
use sequelizer_store::{Scope, StepKind, ThreadStep, ThreadSummary, ThreadTurn};

use sequelizer_context::ask::Outcome;

use super::about::About;
use super::again::Again;
use super::ask::Phase;
use super::ask::view::card_name;
use super::own::from_kept;
use super::{Assistant, How, State, Trace, Turn};
use crate::local::Local;

/// How many threads Recent threads lists.
const RECENT: u32 = 8;

impl Turn {
    /// The turn as a thread keeps it. The store's job owns the copy.
    pub(super) fn kept(&self, name: String) -> ThreadTurn {
        ThreadTurn {
            question: self.question.clone(),
            steps: self.trace.iter().filter_map(step_of).collect(),
            answer: self.kept_answer().into(),
            model: self.model.clone(),
            input_tokens: self.spend.input_tokens,
            output_tokens: self.spend.output_tokens,
            cost_usd: self.spend.cost_usd,
            query: self.kept_query(name),
            about: self.about.as_ref().map(|about| about.kept()),
            aside: self.aside,
        }
    }

    /// The answer's words as kept: the model's, or for a turn read in
    /// phases its sentences and its query, values as `:v1` (a reopened
    /// thread's answers go back to the model, and values never do), never
    /// its rows.
    pub(super) fn kept_answer(&self) -> String {
        let answered = self.answered();
        // What was kept from the question, or wasn't, is part of what
        // came of it.
        let told = self.told.as_ref().filter(|told| told.undone.is_none());
        told.map(|told| told.words())
            .into_iter()
            .chain(self.against.as_ref().map(|against| against.words()))
            .chain((!answered.is_empty()).then_some(answered))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn answered(&self) -> String {
        let Some(asking) = self.ask.as_ref().filter(|_| self.answer.trim().is_empty()) else {
            return self.answer.clone();
        };
        let summary = Some(asking.summary.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| asking.nothing.as_ref().map(|nothing| nothing.why.told()));
        let sql = asking
            .written
            .as_deref()
            .map(|sql| format!("```sql\n{sql}\n```"));
        // What it was answered for goes with the answer.
        let note = asking.note.as_ref().filter(|_| summary.is_some());
        let said = note
            .map(ToString::to_string)
            .into_iter()
            .chain(summary)
            .chain(sql)
            .collect::<Vec<_>>()
            .join("\n\n");
        if !said.is_empty() {
            return said;
        }
        if let Some(table) = asking
            .overview
            .as_ref()
            .and_then(|profiled| profiled.overview.table.as_ref())
        {
            return format!("An overview of {table}.");
        }
        if let Some(nothing) = &asking.nothing {
            return nothing.why.told();
        }
        // Nothing written yet: where it stopped, so the thread shows it.
        let open = asking
            .reading
            .parts
            .iter()
            .find(|part| matches!(part.outcome, Outcome::Missing | Outcome::Several(_)));
        match (asking.phase, open, &asking.why) {
            (Phase::Missing, Some(part), _) => format!("Asked what “{}” means here.", part.words),
            (Phase::Choosing, Some(part), _) => {
                format!("Asked which reading of “{}” was meant.", part.words)
            }
            (Phase::Failed, _, Some(why)) => why.to_string(),
            _ => String::new(),
        }
    }

    fn from_kept(id: u64, kept: ThreadTurn, dialect: sequelizer_sql::Dialect) -> Self {
        let read = kept.query.map(|q| from_kept(q, &kept.answer, dialect));
        let (ask, own) = read.map_or((None, None), |(asking, own)| (Some(asking), own));
        // Read in phases, its words and its query are the reading's.
        let answer = if ask.is_some() {
            String::new()
        } else {
            kept.answer.into()
        };
        Self {
            id,
            question: kept.question,
            trace: kept.steps.into_iter().map(trace_of).collect(),
            answer,
            state: State::Done,
            spend: Spend {
                input_tokens: kept.input_tokens,
                cached_tokens: None,
                output_tokens: kept.output_tokens,
                cost_usd: kept.cost_usd,
            },
            model: kept.model,
            writes: Vec::new(),
            earlier: true,
            streaming: String::new(),
            thinking: String::new(),
            ask,
            own,
            shown: 0,
            differs: None,
            settled: None,
            noticed: None,
            about: kept
                .about
                .map(|about| std::rc::Rc::new(About::from_kept(about))),
            aside: kept.aside,
            described: None,
            told: None,
            against: None,
            again: Again::default(),
            began: std::time::Instant::now(),
            took: None,
            steps_open: false,
        }
    }
}

/// A step as a thread keeps it; the model's thinking isn't kept.
fn step_of(trace: &Trace) -> Option<ThreadStep> {
    let step = |kind, name: &str, text: &str, said: &str, ok| ThreadStep {
        kind,
        name: name.into(),
        text: text.into(),
        said: said.into(),
        ok,
    };
    Some(match trace {
        Trace::Thought { .. } => return None,
        Trace::Remembered { table, note } => step(StepKind::Memory, table, note, "", true),
        Trace::Looked { tool, what } => step(StepKind::Look, tool, what, "", true),
        Trace::Ran { sql, said, ok, how } => {
            let kind = match how {
                How::Read => StepKind::Read,
                How::Plan => StepKind::Plan,
                How::Timed => StepKind::Timed,
            };
            step(kind, how.tool(), sql, said, *ok)
        }
    })
}

fn trace_of(step: ThreadStep) -> Trace {
    match step.kind {
        StepKind::Memory => Trace::Remembered {
            table: step.name,
            note: step.text,
        },
        StepKind::Look => Trace::Looked {
            tool: match &*step.name {
                "describe_table" => "describe_table",
                "find_tables" => "find_tables",
                "facts" => "facts",
                _ => "catalog",
            },
            what: step.text,
        },
        StepKind::Read | StepKind::Plan | StepKind::Timed => Trace::Ran {
            sql: step.text,
            said: step.said,
            ok: step.ok,
            how: match step.kind {
                StepKind::Plan => How::Plan,
                StepKind::Timed => How::Timed,
                StepKind::Memory | StepKind::Look | StepKind::Read => How::Read,
            },
        },
    }
}

impl Assistant {
    /// Threads of this database, newest first, for Recent threads.
    pub(super) fn recent(&self) -> &[ThreadSummary] {
        &self.recent
    }

    /// The thread on disk the panel shows, once its first turn is kept.
    pub const fn thread(&self) -> Option<i64> {
        self.thread
    }

    /// A thread is being read, to be shown.
    pub const fn is_opening(&self) -> bool {
        self.opening.is_some()
    }

    /// The thread shown, or the one being read to be shown.
    pub fn thread_shown(&self) -> Option<i64> {
        self.opening.or(self.thread)
    }

    /// Keeps the newest turn, if it came to an answer, starting a thread
    /// for it if the panel has none yet. Resolves once it is written.
    pub(super) fn keep_turn(&self, cx: &Context<Self>) -> Option<impl Future<Output = ()> + use<>> {
        if self.quiet.is_some() {
            return None;
        }
        let place = self.place.as_ref()?;
        let turn = self.turns.last()?;
        let kept = turn.kept(card_name(&self.turns, self.turns.len() - 1));
        if kept.answer.trim().is_empty() && kept.query.is_none() {
            return None;
        }
        let (turn_id, kept_as) = (turn.id, turn.again.kept_as);
        let title = self.called(self.turns.len() - 1);
        let thread = self.thread;
        // The store's job owns its copies.
        let (label, database) = (place.label.clone(), place.database.clone());
        let writing = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            let thread = match thread {
                Some(thread) => thread,
                None => store.start_thread(scope, &title, SystemTime::now()).ok()?,
            };
            // Asked again: the new version takes the kept one's place.
            let row = match kept_as {
                Some(row) if store.replace_thread_turn(row, &kept).ok()? => row,
                _ => store.add_thread_turn(thread, &kept).ok()?,
            };
            let recent = store.threads(scope, RECENT).unwrap_or_default();
            Some((thread, row, recent))
        });
        let this = cx.entity().downgrade();
        let mut cx = cx.to_async();
        Some(async move {
            let Some((thread, row, recent)) = writing.await.flatten() else {
                return;
            };
            this.update(&mut cx, |assistant, cx| {
                // Another conversation may be shown by now: this turn's
                // isn't the one the next question joins.
                if let Some(turn) = assistant.turns.iter_mut().find(|turn| turn.id == turn_id) {
                    turn.again.kept_as = Some(row);
                    turn.again.told = true;
                    assistant.thread = Some(thread);
                }
                assistant.recent = recent;
                cx.notify();
            })
            .ok();
        })
    }

    /// Reads Recent threads again.
    pub(super) fn load_recent(&mut self, cx: &Context<Self>) {
        let Some(place) = &self.place else {
            return;
        };
        // The store's job owns its copies.
        let (label, database) = (place.label.clone(), place.database.clone());
        let reading = cx.global::<Local>().ask(move |store| {
            store
                .threads(
                    Scope {
                        connection: &label,
                        database: &database,
                    },
                    RECENT,
                )
                .unwrap_or_default()
        });
        self.recent_task = Some(cx.spawn(async move |this, cx| {
            let recent = reading.await.unwrap_or_default();
            this.update(cx, |assistant, cx| {
                assistant.recent = recent;
                assistant.recent_task = None;
                // `SEQUELIZER_DEV_REOPEN=1` shows the newest kept thread.
                if std::env::var_os("SEQUELIZER_DEV_REOPEN").is_some()
                    && assistant.turns.is_empty()
                    && let Some(newest) = assistant.recent.first().map(|thread| thread.id)
                {
                    assistant.open_thread(newest, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Shows thread `thread` from disk, to read and continue. An answer
    /// being written is stopped and kept as far as it came; a drafted
    /// write under way is waited for by staying.
    pub fn open_thread(&mut self, thread: i64, cx: &mut Context<Self>) {
        if self.writing.is_some() || self.thread == Some(thread) {
            return;
        }
        self.leave(cx);
        self.opening = Some(thread);
        let reading = cx
            .global::<Local>()
            .ask(move |store| store.thread_rows(thread).ok());
        self.recent_task = Some(cx.spawn(async move |this, cx| {
            let kept = reading.await.flatten();
            this.update(cx, |assistant, cx| {
                assistant.opening = None;
                if let Some(kept) = kept {
                    assistant.show_kept(thread, kept, cx);
                }
                if let Some((before, after)) = assistant.faster.take() {
                    assistant.use_faster(before, after, cx);
                }
                // What was sent to it meanwhile waited for it.
                assistant.ask_queued(cx);
            })
            .ok();
        }));
    }

    fn show_kept(&mut self, thread: i64, kept: Vec<(i64, ThreadTurn)>, cx: &mut Context<Self>) {
        if self.answering.is_some() || self.writing.is_some() {
            return;
        }
        let mut conversation = Conversation::new();
        self.confirm = None;
        let dialect = self.dialect();
        // One asked on the side is gone on from only while it is the last.
        let main = kept.iter().rposition(|(_, turn)| !turn.aside).unwrap_or(0);
        self.turns = kept
            .into_iter()
            .enumerate()
            .map(|(at, (row, turn))| {
                self.asked += 1;
                // As it was told then: never a value of the person's SQL.
                let answer = turn.answer.clone();
                let mut turn = Turn::from_kept(self.asked, turn, dialect);
                turn.again.kept_as = Some(row);
                if !turn.aside || at > main {
                    conversation.answered(turn.asks(), &answer);
                    turn.again.told = true;
                }
                turn
            })
            .collect();
        // Another thread's turns: every row is measured afresh.
        self.list.reset(self.turns.len());
        self.conversation = Some(conversation);
        self.thread = Some(thread);
        self.recent_task = None;
        self.scroll.scroll_to_bottom();
        cx.emit(super::AssistantEvent::Kept);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_turn_reads_back_as_it_was_drawn() {
        let turn = Turn {
            id: 1,
            question: "How many orders?".into(),
            trace: vec![
                Trace::Remembered {
                    table: "orders".into(),
                    note: "status 9 is lost".into(),
                },
                Trace::Looked {
                    tool: "describe_table",
                    what: "public.orders".into(),
                },
                Trace::Ran {
                    sql: "SELECT count(*) FROM public.orders".into(),
                    said: "1 row · 3 ms".into(),
                    ok: true,
                    how: How::Read,
                },
                Trace::Ran {
                    sql: "SELECT 1".into(),
                    said: "refused".into(),
                    ok: false,
                    how: How::Timed,
                },
            ],
            answer: "12.".to_owned(),
            state: State::Done,
            spend: Spend {
                input_tokens: Some(10),
                cached_tokens: None,
                output_tokens: None,
                cost_usd: Some(0.5),
            },
            model: "ollama/qwen3:8b".into(),
            writes: Vec::new(),
            earlier: false,
            streaming: String::new(),
            thinking: String::new(),
            ask: None,
            shown: 0,
            began: std::time::Instant::now(),
            took: None,
            steps_open: false,
            differs: None,
            settled: None,
            noticed: None,
            about: None,
            aside: true,
            own: None,
            described: None,
            told: None,
            against: None,
            again: Again::default(),
        };
        let back = Turn::from_kept(
            7,
            turn.kept(String::new()),
            sequelizer_sql::Dialect::Postgres,
        );
        assert_eq!(back.id, 7);
        assert_eq!(format!("{:?}", back.trace), format!("{:?}", turn.trace));
        assert_eq!(
            (&*back.question, back.answer.as_str(), &*back.model),
            ("How many orders?", "12.", "ollama/qwen3:8b")
        );
        assert_eq!(back.spend.input_tokens, Some(10));
        assert_eq!(back.spend.cost_usd, Some(0.5));
        assert!(back.aside);
        assert!(matches!(back.state, State::Done));
    }

    #[test]
    fn a_turn_read_in_phases_is_kept_with_its_words_and_query() {
        let mut asking = super::super::ask::Asking::new();
        asking.summary = "Sales were €41,380.".to_owned();
        asking.sql = Some("SELECT 1 WHERE c = 'DE'".into());
        asking.written = Some("SELECT 1 WHERE c = :v1".into());
        let turn = Turn {
            ask: Some(asking),
            ..Turn::new(1, "Sales from Germany?")
        };
        let kept = turn.kept("Sales".to_owned());
        assert_eq!(
            &*kept.answer,
            "Sales were €41,380.\n\n```sql\nSELECT 1 WHERE c = :v1\n```"
        );
        assert!(!kept.answer.contains("DE"));
        let mut asked = super::super::ask::Asking::new();
        asked.phase = Phase::Missing;
        asked.reading.parts.push(sequelizer_context::ask::Part {
            role: sequelizer_context::ask::Role::Filter,
            words: "VIP".into(),
            outcome: Outcome::Missing,
        });
        let turn = Turn {
            ask: Some(asked),
            ..Turn::new(2, "Sales from VIP customers?")
        };
        assert_eq!(
            &*turn.kept(String::new()).answer,
            "Asked what “VIP” means here."
        );
    }

    #[test]
    fn a_refused_timing_is_not_counted_as_run() {
        let denied = Trace::Ran {
            sql: "SELECT 1".into(),
            said: super::super::NOT_ALLOWED.into(),
            ok: false,
            how: How::Timed,
        };
        let refused = Trace::Ran {
            sql: "SELECT 1".into(),
            said: "the query calls pg_sleep()".into(),
            ok: false,
            how: How::Read,
        };
        assert!(!denied.ran());
        assert!(refused.ran());
    }
}
