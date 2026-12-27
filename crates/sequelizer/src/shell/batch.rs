//! Several statements run one after another in one query tab (⌘⇧↵): each
//! gets a result of its own, and the first error stops the rest.

use std::collections::VecDeque;
use std::time::Duration;

use super::LastRun;
use crate::grid::Start;
use crate::units;

/// A statement waiting its turn.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Queued {
    pub(super) sql: Box<str>,
    /// Where it starts in the editor's text, to show its error in place;
    /// `None` for one the window runs itself (COMMIT from the toolbar).
    pub(super) offset: Option<usize>,
    /// Its first line and column in the editor.
    pub(super) start: Start,
}

/// The statements of a tab's last run: those still to run and how each
/// that ran ended. A single statement is a run of one.
#[derive(Debug, Default)]
pub(super) struct Batch {
    queue: VecDeque<Queued>,
    ran: Vec<LastRun>,
    total: usize,
    /// Where the statement running now, or last, starts in the editor.
    at: Option<usize>,
    /// How many were begun, where the rest never will be: the window moved
    /// to another database, and they were written for the one before.
    begun: Option<usize>,
}

impl Batch {
    pub(super) fn new(statements: Vec<Queued>) -> Self {
        Self {
            total: statements.len(),
            queue: statements.into(),
            ran: Vec::new(),
            at: None,
            begun: None,
        }
    }

    /// Statements that haven't begun.
    pub(super) fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// The one running ends as it will; none after it begins.
    pub(super) fn go_no_further(&mut self) {
        if !self.queue.is_empty() {
            self.begun = Some(self.total.saturating_sub(self.queue.len()));
            self.queue.clear();
        }
    }

    /// The next statement to run, taken off the queue.
    pub(super) fn next(&mut self) -> Option<Queued> {
        let next = self.queue.pop_front();
        // Asked again once the run ended, it keeps the last statement's.
        if let Some(queued) = &next {
            self.at = queued.offset;
        }
        next
    }

    /// Where the statement that failed starts in the editor, if one did
    /// and it was the editor's.
    pub(super) fn failed_at(&self) -> Option<usize> {
        self.at.filter(|_| self.failed().is_some())
    }

    /// Which statement runs now, or ran last: they run in order, so it is
    /// the one after those that ended.
    pub(super) const fn current(&self) -> usize {
        self.ran.len()
    }

    /// The current statement ended. A failure drops the rest: they were
    /// written to follow it.
    pub(super) fn ended(&mut self, last: LastRun) {
        self.ran.push(last);
        if last.failed {
            self.queue.clear();
        }
    }

    pub(super) const fn len(&self) -> usize {
        self.total
    }

    /// More than one statement: the results panel has a tab for each.
    pub(super) const fn is_several(&self) -> bool {
        self.total > 1
    }

    /// The statement that failed, if one did.
    pub(super) fn failed(&self) -> Option<usize> {
        self.ran.iter().position(|last| last.failed)
    }

    /// Whether statement `index` ran, or is running now. After a
    /// failure, nothing past it runs.
    pub(super) fn reached(&self, index: usize) -> bool {
        index < self.ran.len()
            || (self.begun.is_none_or(|begun| index < begun)
                && index == self.ran.len()
                && index < self.total
                && self.failed().is_none())
    }

    /// The results header's words for a run of several, once it has
    /// ended, and whether they report a failure: "3 statements · 1.9 s
    /// total", or "Statement 2 of 3 failed · 1 not run".
    pub(super) fn words(&self, running: bool) -> Option<(String, bool)> {
        if running || !self.is_several() {
            return None;
        }
        if let Some(at) = self.failed() {
            let not_run = self.total.saturating_sub(self.ran.len());
            let failed = format!("Statement {} of {} failed", at + 1, self.total);
            return Some((
                if not_run == 0 {
                    failed
                } else {
                    format!("{failed} · {not_run} not run")
                },
                true,
            ));
        }
        if let Some(begun) = self.begun {
            let not_run = self.total.saturating_sub(begun);
            return Some((
                format!(
                    "Moved to another database · {not_run} of {} not run",
                    self.total
                ),
                true,
            ));
        }
        let took: Duration = self.ran.iter().map(|last| last.took).sum();
        Some((
            format!(
                "{} statements · {} total",
                self.total,
                units::duration(took)
            ),
            false,
        ))
    }

    /// Statement `index`'s tab in the results header: "Result 2 · 4
    /// rows", "Result 3 · not run".
    pub(super) fn label(&self, index: usize, running: bool) -> String {
        let name = format!("Result {}", index + 1);
        let Some(last) = self.ran.get(index) else {
            return if index == self.ran.len() && running {
                name
            } else {
                format!("{name} · not run")
            };
        };
        match (last.failed, last.rows, last.paged) {
            (true, ..) => format!("{name} · failed"),
            (false, Some(rows), true) => {
                format!("{name} · {}", units::count(rows, "row", "rows"))
            }
            (false, Some(rows), false) => format!("{name} · {rows} changed"),
            (false, None, _) => name,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Batch, Queued};
    use crate::shell::LastRun;

    fn three() -> Batch {
        Batch::new(
            ["select 1", "update t set a = 1", "select 2"]
                .iter()
                .enumerate()
                .map(|(i, sql)| Queued {
                    sql: (*sql).into(),
                    offset: Some(i * 20),
                    start: (i + 1, 1),
                })
                .collect(),
        )
    }

    fn ran(rows: Option<u64>, paged: bool, failed: bool) -> LastRun {
        LastRun {
            took: Duration::from_millis(300),
            rows,
            paged,
            failed,
        }
    }

    #[test]
    fn statements_come_off_the_queue_in_order() {
        let mut batch = three();
        assert_eq!(batch.next().map(|q| q.start), Some((1, 1)));
        assert_eq!(batch.current(), 0);
        batch.ended(ran(Some(5), true, false));
        assert_eq!(batch.current(), 1);
        assert_eq!(batch.next().map(|q| q.offset), Some(Some(20)));
    }

    #[test]
    fn a_failure_drops_the_statements_after_it() {
        let mut batch = three();
        batch.next();
        batch.ended(ran(Some(5), true, false));
        batch.next();
        batch.ended(ran(None, false, true));
        assert_eq!(batch.next(), None);
        assert_eq!(batch.failed(), Some(1));
        // "Fix it" finds the statement that failed, not the cursor's.
        assert_eq!(batch.failed_at(), Some(20));
        assert_eq!(
            batch.words(false),
            Some(("Statement 2 of 3 failed · 1 not run".into(), true))
        );
        assert_eq!(batch.label(1, false), "Result 2 · failed");
        assert_eq!(batch.label(2, false), "Result 3 · not run");
        assert!(!batch.reached(2));
    }

    #[test]
    fn a_whole_run_adds_up_its_time() {
        let mut batch = three();
        for last in [
            ran(Some(5), true, false),
            ran(Some(3), false, false),
            ran(None, true, false),
        ] {
            batch.next();
            assert_eq!(batch.words(true), None);
            batch.ended(last);
        }
        assert_eq!(
            batch.words(false),
            Some(("3 statements · 900 ms total".into(), false))
        );
        assert_eq!(batch.label(0, false), "Result 1 · 5 rows");
        assert_eq!(batch.label(1, false), "Result 2 · 3 changed");
        assert_eq!(batch.label(2, false), "Result 3");
    }

    #[test]
    fn one_statement_has_no_tabs_or_words_of_its_own() {
        let mut batch = Batch::new(vec![Queued {
            sql: "select 1".into(),
            offset: Some(0),
            start: (1, 1),
        }]);
        batch.next();
        batch.ended(ran(Some(1), true, false));
        assert!(!batch.is_several());
        assert_eq!(batch.words(false), None);
    }

    #[test]
    fn the_running_statement_is_named_plainly() {
        let mut batch = three();
        batch.next();
        assert_eq!(batch.label(0, true), "Result 1");
        assert_eq!(batch.label(1, true), "Result 2 · not run");
        assert!(batch.reached(0));
    }
}
