//! Trying a change where nothing depends on it: what to run, how far it
//! has got, and what it showed.

use super::{NewIndex, Query};

/// What to try, with the queries it is judged by.
#[derive(Debug, Clone, PartialEq)]
pub struct Trial {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub index: NewIndex,
    pub query: Query,
    /// Other queries on the table, to see none gets slower.
    pub others: Vec<Query>,
}

/// How far a trial has got.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrialStep {
    /// The query has run this many times as it is.
    Before(usize),
    /// Those runs are over, at this many milliseconds each.
    Building {
        before_ms: f64,
    },
    /// The index is built, in this many milliseconds.
    Built {
        took_ms: f64,
    },
    After(usize),
    /// The other queries run again.
    Others {
        after_ms: f64,
    },
    /// The server is put back as it was.
    Undoing,
}

/// What the trial showed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tried {
    /// Milliseconds of each run.
    pub before: Vec<f64>,
    pub after: Vec<f64>,
    /// How many of the runs after used the index.
    pub used: usize,
    pub built_ms: f64,
    pub bytes: u64,
    /// The rows of the table it was tried on.
    pub rows: u64,
    /// The other queries, before and after, in milliseconds.
    pub others: Vec<(f64, f64)>,
}

impl Tried {
    #[must_use]
    pub fn before_ms(&self) -> f64 {
        median(&self.before)
    }

    #[must_use]
    pub fn after_ms(&self) -> f64 {
        median(&self.after)
    }

    /// How many times faster it became; under 1 is slower.
    #[must_use]
    pub fn faster(&self) -> f64 {
        self.before_ms() / self.after_ms().max(0.001)
    }

    #[must_use]
    pub fn helped(&self) -> bool {
        self.used > 0 && self.faster() >= 1.2
    }

    /// How many of the other queries became slower by more than a tenth
    /// and more than a millisecond: less is the noise between two runs.
    #[must_use]
    pub fn slower(&self) -> usize {
        self.others
            .iter()
            .filter(|(before, after)| after - before > 1. && *after > before * 1.1)
            .count()
    }
}

/// The middle one of `runs`: one slow run says nothing.
#[must_use]
pub fn median(runs: &[f64]) -> f64 {
    let mut sorted = runs.to_vec(); // the runs keep the order they were made in
    sorted.sort_by(f64::total_cmp);
    match (sorted.get(sorted.len() / 2), sorted.len() % 2) {
        (Some(middle), 1) => *middle,
        (Some(upper), _) => {
            let lower = sorted.get(sorted.len() / 2 - 1).unwrap_or(upper);
            f64::midpoint(*lower, *upper)
        }
        (None, _) => 0.,
    }
}

/// A query and the same one written another way, run with the same
/// values.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// The values, as a person reads them.
    pub values: Box<str>,
    pub rows: u64,
    pub before_ms: f64,
    pub now_ms: f64,
    pub same: Same,
}

/// Whether both returned the same rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Same {
    Yes,
    /// The other returned this many rows, or as many that differ.
    No {
        rows: u64,
    },
}

/// A change a person made, and what was expected of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Made {
    /// The finding's key, and what it was called.
    pub key: Box<str>,
    pub title: Box<str>,
    /// When, in seconds since 1970.
    pub at: i64,
    /// The query it was for, how long that took each time and was
    /// expected to, and how often it ran in a day.
    pub query: Option<i64>,
    pub before_ms: f64,
    pub expected_ms: f64,
    pub calls_a_day: f64,
    /// The SQL that undoes it.
    pub undo: Option<Box<str>>,
}

/// One day of a query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Day {
    /// Days since 1970, where the person is.
    pub day: i64,
    pub calls: u64,
    pub mean_ms: f64,
}

/// What a query took each day, from readings of its calls and total time
/// (oldest first), each counted since the server last reset them. What
/// ran between two readings belongs to the later one's day.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a mean shown to three figures; a call count past 2^52 can't be seen"
)]
pub fn by_day(readings: &[(i64, u64, f64)], offset: i64) -> Vec<Day> {
    let mut days: Vec<(i64, u64, f64)> = Vec::new();
    for pair in readings.windows(2) {
        let [(_, calls, ms), (at, calls_then, ms_then)] = pair else {
            continue;
        };
        // Fewer than before: the server began again from nothing.
        let (ran, took) = if calls_then >= calls {
            (calls_then - calls, (ms_then - ms).max(0.))
        } else {
            (*calls_then, *ms_then)
        };
        let day = (at + offset).div_euclid(86_400);
        match days.last_mut().filter(|(last, ..)| *last == day) {
            Some((_, calls, ms)) => {
                *calls += ran;
                *ms += took;
            }
            None => days.push((day, ran, took)),
        }
    }
    days.into_iter()
        .filter(|(_, calls, _)| *calls > 0)
        .map(|(day, calls, ms)| Day {
            day,
            calls,
            mean_ms: ms / calls as f64,
        })
        .collect()
}

/// What a query took since `at`, from readings of its calls and total
/// time (oldest first): its calls, and the mean of each. `None` before
/// it has run since.
#[must_use]
pub fn since(readings: &[(i64, u64, f64)], at: i64) -> Option<(u64, f64)> {
    let from = readings.partition_point(|(taken, ..)| *taken < at);
    let days = by_day(readings.get(from..)?, 0);
    let calls: u64 = days.iter().map(|day| day.calls).sum();
    #[expect(
        clippy::cast_precision_loss,
        reason = "weights of a mean shown to three figures"
    )]
    let took: f64 = days.iter().map(|day| day.mean_ms * day.calls as f64).sum();
    #[expect(clippy::cast_precision_loss, reason = "as above")]
    (calls > 0).then(|| (calls, took / calls as f64))
}

/// How a change turned out, a while after it was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Too little has run since to say.
    TooSoon,
    Kept,
    /// Faster, by less than was expected.
    Less,
    DidNothing,
}

/// Says how a change that was expected to bring a query from `before_ms`
/// to `expected_ms` turned out at `now_ms`, over `calls` calls since.
#[must_use]
pub fn compared(before_ms: f64, expected_ms: f64, now_ms: f64, calls: u64) -> Change {
    let (hoped, had) = (before_ms - expected_ms, before_ms - now_ms);
    if calls < 20 {
        Change::TooSoon
    } else if had < before_ms * 0.1 {
        Change::DidNothing
    } else if had >= hoped * 0.8 {
        Change::Kept
    } else {
        Change::Less
    }
}

/// Why a change can't be tried.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CantTry {
    /// The query is given something no column says the values of: these
    /// parameters.
    #[error("only you know what {} stands for in it", named(.0))]
    NoValues(Box<[u32]>),
    #[error("the query changes rows, so it isn\u{2019}t run to be timed")]
    Writes,
    #[error("the query calls {0}, which acts on the server")]
    Acts(Box<str>),
    /// Rows changed since the oldest transaction still open keep the
    /// server from using a new index in the transaction that made it.
    #[error(
        "{0} has rows that changed a moment ago, and the server won\u{2019}t use a new index \
         for them yet: vacuum it there, then try again"
    )]
    TooFresh(Box<str>),
    /// Where an index is tried on a copy of the table.
    #[error(
        "{0} is too large to copy for a try: try it on an environment that holds fewer of its rows"
    )]
    TooLarge(Box<str>),
    /// The copy can be read once in a query, and no more.
    #[error("the query reads {0} more than once, which a copy to try on can\u{2019}t be")]
    ReadTwice(Box<str>),
}

/// `$1 and $3`.
fn named(parameters: &[u32]) -> String {
    let named: Vec<String> = parameters.iter().map(|n| format!("${n}")).collect();
    named.join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trial_is_judged_by_its_middle_run() {
        let tried = Tried {
            before: vec![28., 27., 900.],
            after: vec![0.4, 0.5, 0.3, 0.4],
            used: 4,
            others: vec![(10., 10.4), (0.1, 0.3), (10., 14.)],
            ..Tried::default()
        };
        assert!((tried.before_ms() - 28.).abs() < 1e-9);
        assert!((tried.after_ms() - 0.4).abs() < 1e-9);
        assert!((tried.faster() - 70.).abs() < 1e-6);
        assert!(tried.helped());
        assert_eq!(tried.slower(), 1);
        assert!(!Tried { used: 0, ..tried }.helped());
        assert!(!Tried::default().helped());
    }

    #[test]
    fn a_day_is_what_ran_between_its_readings() {
        const DAY: i64 = 86_400;
        let readings = [
            (DAY - 100, 10, 300.),
            (DAY + 100, 20, 600.),
            (DAY + 4_000, 30, 1_000.),
            (2 * DAY + 5, 30, 1_000.),
            // Reset, and run five times since.
            (3 * DAY + 5, 5, 5.),
        ];
        let days = by_day(&readings, 0);
        let said: Vec<(i64, u64)> = days.iter().map(|d| (d.day, d.calls)).collect();
        assert_eq!(said, [(1, 20), (3, 5)]);
        assert!((days[0].mean_ms - 35.).abs() < 1e-9);
        assert!((days[1].mean_ms - 1.).abs() < 1e-9);
        assert_eq!(since(&readings, 2 * DAY).unwrap(), (5, 1.));
        assert_eq!(since(&readings, 9 * DAY), None);
        assert_eq!(by_day(&readings[..1], 0), []);
        assert_eq!(by_day(&readings[..2], -3_600)[0].day, 0);
    }

    #[test]
    fn a_change_is_held_to_what_was_expected_of_it() {
        assert_eq!(compared(31., 0.4, 0.5, 9_000), Change::Kept);
        assert_eq!(compared(31., 0.4, 14., 9_000), Change::Less);
        assert_eq!(compared(31., 0.4, 30., 9_000), Change::DidNothing);
        assert_eq!(compared(31., 0.4, 45., 9_000), Change::DidNothing);
        assert_eq!(compared(31., 0.4, 0.4, 3), Change::TooSoon);
    }
}
