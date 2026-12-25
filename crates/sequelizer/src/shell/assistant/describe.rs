//! Meaning in a conversation: asked to describe the database or a table,
//! the turn follows the window's one description (`shell/meaning`) and
//! ends on what came of it, with the questions only a person can answer;
//! told how the data is ("status 9 are tests"), it keeps that first, with
//! Undo, and then answers with it.

pub(super) mod view;

use gpui::{Context, Entity, SharedString, WeakEntity};
use sequelizer_ai::Trouble;
use sequelizer_context::against::Objection;
use sequelizer_context::ask::{self, Describe};
use sequelizer_context::history::{LineChange, Step};
use sequelizer_context::{Catalog, Name};

use super::{Assistant, AssistantEvent, Rules, State, Turn, compared, fail, prepare, read_rules};
use crate::shell::meaning::{Asking, Finished, Meaning, Progress, nothing_described, telling};

/// A place about Meaning a turn leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// The database's own page.
    Database,
    /// A table's Meaning tab.
    Table(Name),
    History,
    /// What it would change, to check.
    Waiting,
    /// The person's own questions, asked again with it.
    Asked,
}

/// A description a turn asked for.
#[derive(Debug, Clone)]
pub(super) struct Describing {
    pub what: Describe,
    /// What it is called: "orders", "sales.refunds".
    pub name: Box<str>,
    /// Where it is checked: "Staging".
    pub on: Box<str>,
    pub progress: Option<Progress>,
    pub ended: Option<Ended>,
    /// The questions left, answered in place.
    pub asking: Option<Entity<Asking>>,
}

/// What came of it.
#[derive(Debug, Clone)]
pub(super) enum Ended {
    Database(Box<Finished>),
    Table {
        said: usize,
        columns: usize,
        tokens: u64,
    },
}

impl Describing {
    /// What came of it in words, as the conversation keeps it.
    fn words(&self) -> String {
        match &self.ended {
            Some(Ended::Database(done)) => format!(
                "Described {}: {} tables, {} of {} columns. {}",
                self.name, done.tables, done.columns, done.of, done.said
            ),
            Some(Ended::Table { said, columns, .. }) => {
                format!("Described {}: {said} of {columns} columns.", self.name)
            }
            None => format!("Describing {}.", self.name),
        }
        .trim()
        .to_owned()
    }
}

/// What the person said, kept before it was answered.
#[derive(Debug, Clone)]
pub(super) struct Told {
    pub step: Step,
    /// "only rows with status <> 9 count (They are tests)".
    pub line: SharedString,
    /// What undoing it did, once pressed.
    pub undone: Option<SharedString>,
}

/// A line as it was kept, for one row: a rule on rows says which count.
fn said(line: &LineChange) -> String {
    match (&line.after, line.key.strip_prefix("leave-out:")) {
        (Some(why), Some(keep)) => format!("only rows with {keep} count ({why})"),
        (Some(after), None) => format!("{}, “{after}”", line.label),
        (None, _) => format!("{} removed", line.label),
    }
}

/// What the person said that the rows speak against, waiting for them.
#[derive(Debug, Clone)]
pub(super) struct Against {
    pub objections: Vec<Objection>,
    /// The environment it can be kept for alone.
    pub alone: Option<Box<str>>,
    /// What came of it, once pressed.
    pub settled: Option<SharedString>,
}

impl Against {
    /// As the conversation keeps it: never the figures, which come from
    /// the rows.
    pub fn words(&self) -> String {
        let lines: Vec<&str> = self.objections.iter().map(|o| &*o.line).collect();
        let lines = lines.join(", ");
        match &self.settled {
            Some(settled) => format!("{settled} ({lines})"),
            None => format!("Not kept yet, as the data says otherwise: {lines}"),
        }
    }
}

impl Told {
    fn new(step: Step) -> Self {
        let first = step
            .parts
            .iter()
            .flat_map(|part| &part.lines)
            .next()
            .map_or_else(String::new, said);
        let line = match step.lines().saturating_sub(1) {
            0 => first,
            more => format!("{first}, and {more} more"),
        };
        Self {
            step,
            line: line.into(),
            undone: None,
        }
    }

    /// The table or schema it is kept for; `None` for the database.
    pub fn about(&self) -> Option<&Name> {
        self.step.parts.iter().find_map(|part| part.about.as_ref())
    }

    /// "Kept for sales.refunds: …".
    pub fn words(&self) -> String {
        let place = match self.about() {
            None => "the database".to_owned(),
            Some(name) if name.table.is_empty() => name.schema.to_string(),
            Some(name) => name.to_string(),
        };
        format!("Kept for {place}: {}", self.line)
    }

    /// Where it is seen.
    pub fn place(&self) -> Known {
        match self.about() {
            Some(name) if !name.table.is_empty() => Known::Table(name.clone()),
            _ => Known::History,
        }
    }
}

impl Turn {
    /// Whether it follows a description still being written.
    pub(super) fn is_describing(&self) -> bool {
        matches!(self.state, State::Working(_))
            && self.described.as_ref().is_some_and(|d| d.ended.is_none())
    }
}

impl Assistant {
    /// The window's Meaning, which turns ask and follow.
    pub fn set_meaning(&mut self, meaning: &Entity<Meaning>, cx: &mut Context<Self>) {
        let follows = cx.observe(meaning, |assistant, meaning, cx| {
            let progress = meaning.read(cx).progress();
            let Some(turn) = assistant.turns.last_mut().filter(|t| t.is_describing()) else {
                return;
            };
            if let (Some(described), Some(progress)) = (&mut turn.described, progress)
                && described.what == Describe::Database
                && described.progress.as_ref() != Some(&progress)
            {
                described.progress = Some(progress);
                cx.notify();
            }
        });
        self.known = Some((meaning.downgrade(), follows));
    }

    /// What `question` asks to have described, where there is a Meaning
    /// to do it.
    pub(super) fn asks_to_describe(&self, question: &str) -> Option<Describe> {
        self.known.as_ref()?;
        let place = self.place.as_ref()?;
        let group = place.saved.as_ref().map(|saved| &*saved.group.name);
        let names: Vec<&str> = std::iter::once(&*place.database).chain(group).collect();
        ask::asks_to_describe(question, &names, &self.catalog)
    }

    /// Ends the turn that follows a description: by Stop, which stops
    /// that too and keeps what is done, or by leaving the conversation,
    /// which lets it go on. Whether there was one.
    pub(super) fn end_describing(&mut self, stop: bool, cx: &mut Context<Self>) -> bool {
        let Some(turn) = self.turns.last_mut().filter(|t| t.is_describing()) else {
            return false;
        };
        turn.state = State::Stopped(if stop {
            "Stopped. What was described is kept.".into()
        } else {
            "It goes on by itself.".into()
        });
        turn.answer = turn
            .described
            .as_ref()
            .map_or_else(String::new, Describing::words);
        self.answering = None;
        self.started = None;
        if stop && let Some((meaning, _)) = &self.known {
            meaning.update(cx, Meaning::stop_describing).ok();
        }
        if let Some(keeping) = self.keep_turn(cx) {
            // On purpose: it is written whether or not it is waited for.
            cx.spawn(async move |_, _| keeping.await).detach();
        }
        cx.emit(AssistantEvent::Kept);
        self.ask_queued(cx);
        cx.notify();
        true
    }

    /// Undo on what the person said.
    pub(super) fn undo_told(&mut self, turn: u64, cx: &mut Context<Self>) {
        let Some((meaning, _)) = &self.known else {
            return;
        };
        let Some(told) = self
            .turns
            .iter_mut()
            .find(|t| t.id == turn)
            .and_then(|t| t.told.as_mut())
            .filter(|told| told.undone.is_none())
        else {
            return;
        };
        // The store's job owns its copy.
        let step = told.step.clone();
        let Ok(undoing) = meaning.update(cx, |meaning, cx| meaning.take_back(step, cx)) else {
            return;
        };
        // One press: another would undo nothing.
        told.undone = Some("Undoing…".into());
        cx.spawn(async move |this, cx| {
            let said = undoing.await;
            this.update(cx, |assistant, cx| {
                let told = assistant
                    .turns
                    .iter_mut()
                    .find(|t| t.id == turn)
                    .and_then(|t| t.told.as_mut());
                if let Some(told) = told {
                    told.undone = Some(said);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// "Leave it as it was": the answer before stands.
    pub(super) fn leave_against(&mut self, turn: u64, cx: &mut Context<Self>) {
        self.settle_against(turn, "Left as it was.".into(), cx);
    }

    fn settle_against(&mut self, turn: u64, said: SharedString, cx: &mut Context<Self>) {
        let against = self
            .turns
            .iter_mut()
            .find(|t| t.id == turn)
            .and_then(|t| t.against.as_mut());
        if let Some(against) = against {
            against.settled = Some(said);
        }
        if self.turns.last().is_some_and(|t| t.id == turn) {
            self.keep_shown(cx);
        }
        cx.notify();
    }

    /// Keeps what the rows speak against all the same; the question it
    /// was said of is then answered again with it.
    pub(super) fn keep_against(&mut self, turn: u64, cx: &mut Context<Self>) {
        let Some((meaning, _)) = &self.known else {
            return;
        };
        let Some((question, against)) = self
            .turns
            .iter_mut()
            .find(|t| t.id == turn)
            .and_then(|t| Some((&t.question, t.against.as_mut()?)))
            .filter(|(_, against)| against.settled.is_none())
        else {
            return;
        };
        // The store's job owns what it keeps.
        let objections = against.objections.clone();
        let what = telling::said(question);
        let Ok(keeping) = meaning.update(cx, |meaning, cx| meaning.keep_mine(objections, what, cx))
        else {
            return;
        };
        // One press: another would keep nothing more.
        against.settled = Some("Keeping it…".into());
        cx.spawn(async move |this, cx| {
            let kept = keeping.await;
            this.update(cx, |assistant, cx| {
                let done = kept.is_ok();
                let said = kept.unwrap_or_else(|why| why);
                assistant.settle_against(turn, said, cx);
                if done {
                    assistant.answer_again(turn, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Answers the newest turn with what it said kept, where there is an
    /// answer before it to put right.
    pub(super) fn answer_again(&mut self, turn: u64, cx: &mut Context<Self>) {
        if self.answering.is_some() {
            self.again_after = Some(turn);
            return;
        }
        let follows = self.turns.len() > 1;
        let newest = self.turns.last_mut().filter(|t| t.id == turn);
        let Some(newest) = newest.filter(|_| follows) else {
            return;
        };
        newest.state = State::Working("Thinking…");
        newest.began = std::time::Instant::now();
        // The answer's own copy.
        let question = newest.question.clone();
        self.start(&question, cx);
    }

    /// The table something the person said is about, from their words and
    /// the answer before.
    fn told_about(&self, question: &str) -> Option<Name> {
        let before = self.turns.iter().rev().nth(1);
        let read = before.map_or("", |turn| {
            turn.ask
                .as_ref()
                .and_then(|asking| asking.written.as_deref())
                .unwrap_or(&turn.answer)
        });
        // The task's own copy.
        ask::told_about(question, read, &self.catalog).map(|table| table.name.clone())
    }
}

/// Describes `what` for the newest turn, and ends it on what came of it.
pub(super) async fn describe(
    this: &WeakEntity<Assistant>,
    rules: Option<Rules>,
    what: Describe,
    question: &str,
    cx: &mut gpui::AsyncApp,
) {
    let ended = match begin(this, rules, &what, question, cx) {
        Some(meaning) => follow(&meaning, &what, cx).await,
        None => return,
    };
    this.update(cx, |assistant, cx| {
        // Entity handles are cheap references.
        let meaning = assistant.known.as_ref().and_then(|(m, _)| m.upgrade());
        let asking = match (&ended, meaning) {
            (Ok(Ended::Database(_)), Some(meaning)) => {
                meaning.update(cx, |meaning, cx| meaning.ask_inline(cx))
            }
            _ => None,
        };
        let mut words = None;
        assistant.update_turn(cx, |turn| {
            turn.took = Some(turn.began.elapsed().as_secs());
            match (ended, &mut turn.described) {
                (Ok(ended), Some(described)) => {
                    described.ended = Some(ended);
                    described.asking = asking;
                    turn.answer = described.words();
                    turn.state = State::Done;
                    words = Some(turn.answer.clone());
                }
                (Err(trouble), _) => {
                    turn.described = None;
                    turn.state = fail(trouble, None);
                }
                (Ok(_), None) => {}
            }
        });
        // A follow-up is told what came of it.
        if let (Some(words), Some(conversation)) = (words, &mut assistant.conversation) {
            conversation.answered(question, &words);
            if let Some(turn) = assistant.turns.last_mut() {
                turn.again.told = true;
            }
        }
    })
    .ok();
}

/// Checks a model may be asked, and shows the turn as describing.
fn begin(
    this: &WeakEntity<Assistant>,
    rules: Option<Rules>,
    what: &Describe,
    question: &str,
    cx: &mut gpui::AsyncApp,
) -> Option<WeakEntity<Meaning>> {
    this.update(cx, |assistant, cx| {
        assistant.rules.clone_from(&rules);
        assistant.narrow();
        // The same model, key and limit as an answer's.
        if let Err(state) = prepare(assistant, rules, question) {
            assistant.update_turn(cx, |turn| turn.state = state);
            return None;
        }
        let place = assistant.place.as_ref()?;
        // The turn's own copies.
        let on = place
            .environment
            .as_ref()
            .map_or_else(|| "this connection".into(), |e| e.name.clone());
        let name = match what {
            Describe::Database => place.database.clone(),
            Describe::Table(name) => name.to_string().into(),
        };
        let described = Describing {
            what: what.clone(),
            name,
            on,
            progress: None,
            ended: None,
            asking: None,
        };
        // A weak handle is a cheap reference.
        let meaning = assistant.known.as_ref().map(|(meaning, _)| meaning.clone());
        assistant.update_turn(cx, |turn| {
            // What went with a question didn't go here.
            turn.trace.clear();
            turn.described = Some(described);
            turn.state = State::Working("Describing…");
        });
        meaning
    })
    .ok()
    .flatten()
}

async fn follow(
    meaning: &WeakEntity<Meaning>,
    what: &Describe,
    cx: &mut gpui::AsyncApp,
) -> Result<Ended, Trouble> {
    let closed = || Trouble::new("The connection was closed", "Open it and ask again.");
    let name = match what {
        Describe::Database => {
            let ending = meaning
                .update(cx, Meaning::describe_all)
                .map_err(|_| closed())?;
            let done = ending.await.map_err(|_| nothing_described())?;
            if done.progress.lines == 0 {
                let why = done.missed.map_or_else(nothing_described, |missed| {
                    Trouble::new(missed.as_ref(), "")
                });
                return Err(why);
            }
            return Ok(Ended::Database(Box::new(done)));
        }
        Describe::Table(name) => name,
    };
    let tokens = meaning
        .update(cx, |meaning, cx| meaning.describe_one(name, cx))
        .map_err(|_| closed())?
        .await?;
    let (said, columns) = meaning
        .read_with(cx, |meaning, _| meaning.table_known(name))
        .map_err(|_| closed())?;
    Ok(Ended::Table {
        said,
        columns,
        tokens,
    })
}

/// Keeps what the person said is so, before it is answered: the rules to
/// answer with, read again with it. Where it changed nothing, or couldn't
/// be kept, the answer goes on as it would have.
pub(super) async fn take_in(
    this: &WeakEntity<Assistant>,
    rules: Option<Rules>,
    question: &str,
    cx: &mut gpui::AsyncApp,
) -> Option<Rules> {
    if !ask::tells(question) {
        return rules;
    }
    let found = this
        .update(cx, |assistant, cx| {
            // Heard already, and kept all the same: only answered now.
            if assistant.turns.last().is_some_and(|t| t.against.is_some()) {
                return None;
            }
            // A weak handle is a cheap reference.
            let meaning = assistant.known.as_ref()?.0.clone();
            assistant.update_turn(cx, |turn| {
                turn.state = State::Working("Keeping what you said…");
            });
            Some((meaning, assistant.told_about(question)))
        })
        .ok()
        .flatten();
    let Some((meaning, about)) = found else {
        return rules;
    };
    let Ok(heard) = telling::heard(&meaning, about, question, cx).await else {
        return rules;
    };
    let alone = meaning
        .read_with(cx, |meaning, _| meaning.alone_here())
        .ok()
        .flatten();
    let again = this
        .update(cx, |assistant, cx| {
            assistant.update_turn(cx, |turn| {
                turn.told = heard.step.map(|step| Box::new(Told::new(step)));
                turn.against = (!heard.against.is_empty()).then(|| {
                    Box::new(Against {
                        objections: heard.against,
                        alone,
                        settled: None,
                    })
                });
            });
            let place = assistant.place.clone()?;
            let catalog: std::sync::Arc<Catalog> = std::sync::Arc::clone(&assistant.whole);
            let reading = read_rules(&place, std::sync::Arc::clone(&catalog), cx);
            Some((place, catalog, reading))
        })
        .ok()
        .flatten();
    match again {
        Some((place, catalog, reading)) => compared(reading.await, &place, catalog, cx).await,
        None => rules,
    }
}

/// Ends a turn that only said something: with no answer before it, there
/// is nothing to answer again, and one the rows speak against waits for
/// the person. Whether it was one.
pub(super) fn only_told(this: &WeakEntity<Assistant>, cx: &mut gpui::AsyncApp) -> bool {
    this.update(cx, |assistant, cx| {
        let first = assistant.turns.len() == 1;
        let (told, waits) = assistant.turns.last().map_or((false, false), |turn| {
            let against = turn.against.as_ref();
            (
                turn.told.is_some(),
                against.is_some_and(|a| a.settled.is_none()),
            )
        });
        let ends = waits || (first && told);
        if ends {
            assistant.update_turn(cx, |turn| turn.state = State::Done);
            // What is asked next is told it.
            if let (Some(turn), Some(conversation)) =
                (assistant.turns.last(), &mut assistant.conversation)
            {
                conversation.answered(&turn.question, &turn.kept_answer());
            }
        }
        ends
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_on_rows_says_which_count() {
        let line = |key: &str, label: &str, after: Option<&str>| {
            said(&LineChange {
                key: key.into(),
                label: label.into(),
                before: None,
                after: after.map(Into::into),
            })
        };
        assert_eq!(
            line("leave-out:status <> 9", "Leave out", Some("tests")),
            "only rows with status <> 9 count (tests)"
        );
        assert_eq!(
            line("unit:amount", "amount: unit", Some("cents")),
            "amount: unit, “cents”"
        );
        assert_eq!(
            line("unit:amount", "amount: unit", None),
            "amount: unit removed"
        );
    }

    /// A correction's chart was named after the correction.
    #[test]
    fn an_answer_corrected_keeps_its_questions_name() {
        let mut turns = vec![
            Turn::new(1, "How many refunds?"),
            Turn::new(2, "9 are tests"),
        ];
        assert_eq!(super::super::ask::view::asked(&turns, 1), "9 are tests");
        turns[1].told = Some(Box::new(Told::new(Step {
            what: "You said: 9 are tests".into(),
            by_ai: false,
            at: std::time::SystemTime::UNIX_EPOCH,
            parts: Vec::new(),
            live: 0,
        })));
        assert_eq!(
            super::super::ask::view::asked(&turns, 1),
            "How many refunds?"
        );
    }
}
