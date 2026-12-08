//! Undo and redo, in groups a person would expect: a run of typing is one
//! step until a pause in the word (a space, a new line) or a cursor move.

use std::ops::Range;

use crate::Selection;

/// What kind of edit, for grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// Characters typed one at a time; runs join into one undo step.
    Typing,
    /// Backspace or delete one at a time; runs join too.
    Deleting,
    /// Anything else: paste, cut, indent, comment, move lines. Always its own step.
    Other,
}

/// One replacement, kept both ways.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    /// Where it was, before the batch.
    pub old_range: Range<usize>,
    /// Where it is, after the batch.
    pub new_range: Range<usize>,
    pub old_text: Box<str>,
    pub new_text: Box<str>,
}

/// One batch of non-overlapping changes, applied together (one per cursor).
pub(crate) type Batch = Vec<Change>;

#[derive(Debug, Clone)]
pub(crate) struct Transaction {
    pub batches: Vec<Batch>,
    pub before: Vec<Selection>,
    pub after: Vec<Selection>,
    kind: EditKind,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct History {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    /// The next edit starts a new step.
    sealed: bool,
    /// The last character typed, to break runs at word ends.
    last_typed: Option<char>,
}

/// Undo steps kept; older ones are dropped.
const LIMIT: usize = 1_000;

impl History {
    /// Records a batch. Joins it to the last step when it continues a run
    /// of the same kind from where that step left the cursors.
    pub fn record(
        &mut self,
        batch: Batch,
        kind: EditKind,
        before: &[Selection],
        typed: Option<char>,
    ) {
        self.redo.clear();
        let breaks_word = match (self.last_typed, typed) {
            (Some(previous), Some(c)) => {
                c == '\n' || (previous.is_whitespace() && !c.is_whitespace())
            }
            _ => false,
        };
        let joins = !self.sealed
            && kind != EditKind::Other
            && !breaks_word
            && self
                .undo
                .last()
                .is_some_and(|last| last.kind == kind && last.after == before);
        self.sealed = false;
        self.last_typed = typed;
        match self.undo.last_mut() {
            Some(last) if joins => last.batches.push(batch),
            _ => {
                // The cursors before this step, to put back on undo.
                self.undo.push(Transaction {
                    batches: vec![batch],
                    before: before.to_vec(),
                    after: before.to_vec(),
                    kind,
                });
                if self.undo.len() > LIMIT {
                    self.undo.remove(0);
                }
            }
        }
    }

    /// The cursors after the step just recorded.
    pub fn set_after(&mut self, after: &[Selection]) {
        if let Some(last) = self.undo.last_mut() {
            after.clone_into(&mut last.after);
        }
    }

    /// The next edit starts a new step.
    pub fn seal(&mut self) {
        self.sealed = true;
        self.last_typed = None;
    }

    pub fn pop_undo(&mut self) -> Option<Transaction> {
        self.seal();
        self.undo.pop()
    }

    pub fn push_redo(&mut self, transaction: Transaction) {
        self.redo.push(transaction);
    }

    pub fn pop_redo(&mut self) -> Option<Transaction> {
        self.seal();
        self.redo.pop()
    }

    pub fn push_undo(&mut self, transaction: Transaction) {
        self.undo.push(transaction);
    }
}
