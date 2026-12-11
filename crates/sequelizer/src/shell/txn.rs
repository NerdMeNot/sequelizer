//! The person's transaction on the window's connection: whether one is
//! open, how long, how many statements it holds, and whether it has sat
//! idle long enough to warn about. The session is the window's, so every
//! tab shares it.

use std::time::{Duration, Instant};

use gpui::Task;
use sequelizer_engine::Transaction;

/// A transaction left this long since its last statement is warned about:
/// it holds its locks, and other sessions may be waiting on them.
pub(super) const IDLE_WARNING: Duration = Duration::from_mins(5);

/// How often an open transaction's age is redrawn: it is written in
/// minutes, so nothing redraws in between.
pub(super) const TICK: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Txn {
    state: Transaction,
    /// When it was seen to begin.
    began: Option<Instant>,
    /// Statements run in it after the one that began it.
    statements: u32,
    /// When its last statement ended.
    last: Option<Instant>,
    /// Redraws once a minute while it is open; dropped when it ends.
    pub(super) tick: Option<Task<()>>,
    /// The person agreed to close the window with it open.
    pub(super) let_go: bool,
}

impl Txn {
    pub(super) const fn state(&self) -> Transaction {
        self.state
    }

    /// A statement ended and left the session in `state`, at `now`.
    /// Returns whether a transaction is open now and none was before, so
    /// the caller starts redrawing its age.
    pub(super) fn ran(&mut self, state: Transaction, now: Instant) -> bool {
        let began = !self.state.is_open() && state.is_open();
        match (self.state.is_open(), state.is_open()) {
            (_, false) => {
                *self = Self::default();
                return false;
            }
            (false, true) => {
                self.began = Some(now);
                self.statements = 0;
            }
            (true, true) => self.statements = self.statements.saturating_add(1),
        }
        self.state = state;
        self.last = Some(now);
        began
    }

    /// The connection was lost or replaced: whatever was open is gone.
    pub(super) fn ended(&mut self) {
        let let_go = self.let_go;
        *self = Self::default();
        self.let_go = let_go;
    }

    /// The toolbar's words for it at `now`, and whether they warn: "In a
    /// transaction · 3 statements · 4 min". `None` when none is open.
    pub(super) fn words(&self, now: Instant) -> Option<(String, bool)> {
        let age = |at: Option<Instant>| at.map_or(Duration::ZERO, |at| now.duration_since(at));
        match self.state {
            Transaction::Idle => None,
            Transaction::Failed => {
                Some(("Transaction failed: roll back to go on".to_owned(), true))
            }
            Transaction::Open => {
                let statements = match self.statements {
                    0 => "nothing run yet".to_owned(),
                    1 => "1 statement".to_owned(),
                    n => format!("{n} statements"),
                };
                let idle = age(self.last);
                let tail = if idle >= IDLE_WARNING {
                    format!("idle {}, holding its locks", minutes(idle))
                } else {
                    minutes(age(self.began))
                };
                Some((
                    format!("In a transaction · {statements} · {tail}"),
                    idle >= IDLE_WARNING,
                ))
            }
        }
    }
}

/// A transaction's age as people say it, to the minute.
fn minutes(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "under a minute".to_owned(),
        1..60 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use sequelizer_engine::Transaction;

    use super::Txn;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn a_transaction_counts_what_runs_after_its_begin() {
        let start = Instant::now();
        let mut txn = Txn::default();
        assert_eq!(txn.words(start), None);
        assert!(txn.ran(Transaction::Open, start));
        assert_eq!(
            txn.words(start),
            Some((
                "In a transaction · nothing run yet · under a minute".into(),
                false
            ))
        );
        assert!(!txn.ran(Transaction::Open, start + MINUTE));
        assert!(!txn.ran(Transaction::Open, start + MINUTE * 2));
        assert_eq!(
            txn.words(start + MINUTE * 4),
            Some(("In a transaction · 2 statements · 4 min".into(), false))
        );
    }

    #[test]
    fn one_left_idle_is_warned_about() {
        let start = Instant::now();
        let mut txn = Txn::default();
        txn.ran(Transaction::Open, start);
        txn.ran(Transaction::Open, start + MINUTE);
        assert_eq!(
            txn.words(start + MINUTE * 7),
            Some((
                "In a transaction · 1 statement · idle 6 min, holding its locks".into(),
                true
            ))
        );
        assert_eq!(
            txn.words(start + MINUTE * 95).map(|(_, warns)| warns),
            Some(true)
        );
    }

    #[test]
    fn a_failed_one_says_how_to_go_on_and_an_end_clears_it() {
        let start = Instant::now();
        let mut txn = Txn::default();
        txn.ran(Transaction::Open, start);
        txn.ran(Transaction::Failed, start);
        assert_eq!(
            txn.words(start),
            Some(("Transaction failed: roll back to go on".into(), true))
        );
        assert!(!txn.ran(Transaction::Idle, start));
        assert_eq!(txn.words(start), None);
        // Begun again, it counts from nothing.
        assert!(txn.ran(Transaction::Open, start));
        assert_eq!(
            txn.words(start).map(|(text, _)| text),
            Some("In a transaction · nothing run yet · under a minute".into())
        );
    }

    #[test]
    fn hours_are_written_with_their_minutes() {
        assert_eq!(super::minutes(MINUTE * 61), "1 h 1 min");
        assert_eq!(super::minutes(Duration::from_secs(59)), "under a minute");
    }
}
