//! What a conversation asks of Meaning: describe the whole database or a
//! table, how far that is, what came of it, and the questions only a
//! person can answer. The run is the window's one run, however it was
//! started: a conversation only follows it.

use gpui::{Context, Entity, SharedString, prelude::*};
use sequelizer_ai::Trouble;
use sequelizer_context::Name;
use tokio::sync::oneshot;

use super::asking::Asking;
use super::run::{Run, Step};
use super::{Meaning, Setup};

/// How far the description under way is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Progress {
    pub tables: usize,
    /// Tables written, or tried.
    pub done: usize,
    /// The person's queries read; `None` while they are.
    pub statements: Option<usize>,
    /// Lines written and kept so far.
    pub lines: usize,
    /// Every table is in: the database as a whole is being written.
    pub whole: bool,
    /// Checked against the rows, not written from names alone.
    pub values: bool,
}

impl Progress {
    fn of(run: &Run) -> Self {
        Self {
            tables: run.tables.len(),
            done: run.tried(),
            statements: run.statements,
            lines: run.lines,
            whole: run.step == Step::Whole,
            values: run.values,
        }
    }
}

/// What came of describing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Finished {
    /// What the database is, in its own words.
    pub said: String,
    pub tables: usize,
    pub columns: usize,
    pub of: usize,
    /// The words people use that it knows.
    pub words: usize,
    pub tokens: u64,
    /// Changes to lines there already, waiting to be checked.
    pub waits: usize,
    /// The run as it ended.
    pub progress: Progress,
    /// What wasn't described, and why.
    pub missed: Option<SharedString>,
}

/// Those waiting for the description asked for, or under way.
#[derive(Default)]
pub(super) struct Waiting {
    /// Asked for: it starts once what is known is read afresh.
    asked: bool,
    tell: Vec<oneshot::Sender<Finished>>,
    /// The run that ended, until what it wrote is read again.
    ended: Option<(Progress, u64)>,
}

impl Waiting {
    /// Whether a conversation waits to be told how it ends.
    pub(super) const fn is_told(&self) -> bool {
        !self.tell.is_empty()
    }
}

impl Meaning {
    /// Describes the whole database as its setup stands (or as it starts
    /// out), unless that is under way: what came of it, or nothing where
    /// there was nothing to describe or it couldn't start.
    pub(in crate::shell) fn describe_all(
        &mut self,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Finished> {
        let (finished, receiver) = oneshot::channel();
        self.waiting.tell.push(finished);
        if self.run.is_none() {
            self.waiting.asked = true;
            // The rights and the model may have changed since.
            self.load(cx);
        }
        receiver
    }

    /// Stops the description under way, or one asked for.
    pub(in crate::shell) fn stop_describing(&mut self, cx: &mut Context<Self>) {
        self.waiting.asked = false;
        if self.run.is_some() {
            self.end(cx);
        }
    }

    pub(in crate::shell) fn progress(&self) -> Option<Progress> {
        self.run.as_ref().map(Progress::of)
    }

    /// Notes how a run ended, for those waiting.
    pub(super) fn note_ended(&mut self, run: &Run) {
        self.waiting.ended = Some((Progress::of(run), run.tokens));
    }

    /// What is known was read: starts what was asked for, or tells those
    /// waiting what came of it.
    pub(super) fn tell_waiting(&mut self, cx: &mut Context<Self>) {
        let read = self.known.as_ref().is_some_and(|k| k.catalog.is_some());
        if self.waiting.asked && read {
            self.waiting.asked = false;
            self.setup.get_or_insert_with(Setup::default);
            self.start(cx);
            if self.run.is_none() {
                // Nothing to describe, or no model: they hear it at once.
                self.waiting.tell.clear();
            }
            return;
        }
        if self.run.is_some() {
            return;
        }
        let Some((progress, tokens)) = self.waiting.ended.take() else {
            return;
        };
        let finished = self.finished(progress, tokens);
        for waiting in self.waiting.tell.drain(..) {
            // One that left hears nothing; each other gets its own copy.
            waiting.send(finished.clone()).ok();
        }
    }

    /// It couldn't be read: nobody is kept waiting.
    pub(super) fn let_waiting_go(&mut self) {
        self.waiting = Waiting::default();
    }

    fn finished(&self, progress: Progress, tokens: u64) -> Finished {
        let known = self.known.as_ref();
        let described = known.and_then(super::Known::described);
        let about = known.map_or_else(String::new, |known| {
            let lines = known.database.about.iter().map(ToString::to_string);
            lines.collect::<Vec<_>>().join(" ")
        });
        Finished {
            said: about,
            tables: described.map_or(0, |d| d.tables),
            columns: described.map_or(0, |d| d.columns),
            of: described.map_or(0, |d| d.of),
            words: known.map_or(0, |known| known.database.terms.len()),
            tokens,
            waits: known.map_or(0, super::Known::waits),
            progress,
            missed: self.missed.clone(),
        }
    }

    /// The questions still open, to draw in a conversation; `None` with
    /// none. Each answer is kept as it is given.
    pub(in crate::shell) fn ask_inline(&self, cx: &mut Context<Self>) -> Option<Entity<Asking>> {
        let known = self.known.as_ref().filter(|k| !k.asks.is_empty())?;
        // The conversation's own copies: they go as they are answered.
        let asks = known.asks.clone();
        let asking = cx.new(|cx| Asking::new(asks, cx).inline());
        // Lives as long as the conversation draws it.
        cx.subscribe(&asking, |meaning, _, event, cx| meaning.answered(event, cx))
            .detach();
        Some(asking)
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn knows_word(&self, word: &str) -> bool {
        let terms = self.known.as_ref().map(|known| &known.database.terms);
        terms.is_some_and(|terms| terms.iter().any(|t| t.name.as_str() == word))
    }

    /// The columns a table has, and how many of them are known.
    pub(in crate::shell) fn table_known(&self, name: &Name) -> (usize, usize) {
        let columns = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.get(name))
            .map_or(0, |table| table.columns.len());
        let said = self
            .known
            .as_ref()
            .and_then(|known| known.facts.get(name))
            .map_or(0, |facts| {
                facts.columns.iter().filter(|c| !c.is_empty()).count()
            });
        (said.min(columns), columns)
    }
}

/// Why nothing was described, when nothing says so.
pub(in crate::shell) fn nothing_described() -> Trouble {
    Trouble::new(
        "There was nothing to describe",
        "Pick what to describe on the database's page.",
    )
}
