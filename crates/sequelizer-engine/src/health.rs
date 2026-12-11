//! Admin's Health: where the database spends its time, vacuum and freeze,
//! replication and IO, as facts any engine's driver can fill in. Times are
//! seconds since 1970 on the server's clock, so readings taken on this Mac
//! compare with the server's own reset times.
//!
//! The statistics a server keeps about its statements are totals since
//! they were last reset. What happened over the last day or week is the
//! difference from a reading kept then: [`Totals::reading`] makes one to
//! keep, [`Totals::since`] takes the difference, and [`baseline`],
//! [`keep_now`] and [`stale`] decide which readings to use and keep.

use std::collections::HashMap;
use std::time::Duration;

/// Everything Health shows, read at `at`.
#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    pub at: i64,
    pub statements: Statements,
    pub tables: Vec<TableHealth>,
    pub vacuum: VacuumFacts,
    pub replication: Replication,
    pub io: Io,
}

/// The server's statement statistics, or why there are none.
#[derive(Debug, Clone, PartialEq)]
pub enum Statements {
    /// The module isn't loaded when the server starts: it needs a setting
    /// and one restart.
    NotLoaded,
    /// Loaded, but not yet created in this database. `may`: this login may
    /// create it.
    NotCreated {
        may: bool,
    },
    Ready(Box<Totals>),
}

/// Calls and time, added up.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Counter {
    pub calls: u64,
    pub total_ms: f64,
    /// How many statements.
    pub count: u64,
}

impl Counter {
    fn minus(self, then: Self) -> Self {
        Self {
            calls: self.calls.saturating_sub(then.calls),
            total_ms: (self.total_ms - then.total_ms).max(0.0),
            count: self.count,
        }
    }
}

/// One statement's totals, its constants replaced by `$1`, `$2`, ….
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub id: i64,
    /// The login that ran it.
    pub login: Box<str>,
    pub query: Box<str>,
    pub calls: u64,
    pub total_ms: f64,
    pub rows: u64,
}

impl Statement {
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a mean shown to three figures; a call count past 2^52 can't be seen"
    )]
    pub fn mean_ms(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.total_ms / self.calls as f64
        }
    }
}

/// The statements' totals since the server last reset them.
#[derive(Debug, Clone, PartialEq)]
pub struct Totals {
    /// When the server last reset them, if it says.
    pub reset: Option<i64>,
    /// Those this login may read, most time first.
    pub statements: Vec<Statement>,
    /// Other logins' statements, whose text this login may not read.
    pub hidden: Counter,
    /// Every statement on this database.
    pub all: Counter,
}

/// What Health keeps of a read, to tell what happened since.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub taken: i64,
    pub reset: Option<i64>,
    pub all: Counter,
    pub hidden: Counter,
    /// Each statement's id, calls and time.
    pub statements: Vec<(i64, u64, f64)>,
}

impl Totals {
    /// The reading to keep of these totals, read at `taken`.
    #[must_use]
    pub fn reading(&self, taken: i64) -> Reading {
        Reading {
            taken,
            reset: self.reset,
            all: self.all,
            hidden: self.hidden,
            statements: self
                .statements
                .iter()
                .map(|s| (s.id, s.calls, s.total_ms))
                .collect(),
        }
    }

    /// What happened since `then`: each statement's calls and time since,
    /// those not run since left out. `None` when the server has reset its
    /// statistics since (the totals went down, or the reset time moved).
    #[must_use]
    pub fn since(&self, then: &Reading) -> Option<Self> {
        if self.reset != then.reset || self.all.calls < then.all.calls {
            return None;
        }
        let before: HashMap<i64, (u64, f64)> = then
            .statements
            .iter()
            .map(|&(id, calls, total)| (id, (calls, total)))
            .collect();
        let mut statements: Vec<Statement> = self
            .statements
            .iter()
            .filter_map(|s| {
                let (calls, total) = match before.get(&s.id) {
                    // Fewer calls than then: the server dropped the
                    // statement to make room and began it again.
                    Some(&(calls, total)) if calls <= s.calls => {
                        (s.calls - calls, (s.total_ms - total).max(0.0))
                    }
                    Some(_) | None => (s.calls, s.total_ms),
                };
                (calls > 0).then(|| Statement {
                    calls,
                    total_ms: total,
                    // Rows aren't kept in a reading: these are since reset.
                    ..s.clone()
                })
            })
            .collect();
        statements.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
        let count = u64::try_from(statements.len()).unwrap_or(u64::MAX);
        Some(Self {
            reset: self.reset,
            statements,
            hidden: self.hidden.minus(then.hidden),
            all: Counter {
                count,
                ..self.all.minus(then.all)
            },
        })
    }
}

/// The reading to measure a span of `span` seconds from, among those
/// taken at `taken`: the newest at least three quarters of the span old,
/// and no older than twice the span. `None` when there is none.
#[must_use]
pub fn baseline(taken: &[i64], now: i64, span: i64) -> Option<i64> {
    let newest = now - span * 3 / 4;
    let oldest = now - span * 2;
    taken
        .iter()
        .copied()
        .filter(|&t| t <= newest && t >= oldest)
        .max()
}

/// How long between readings kept.
const EVERY: i64 = 3_600;
const DAY: i64 = 86_400;

/// Whether to keep a reading now: none yet, or the newest is an hour old.
#[must_use]
pub fn keep_now(taken: &[i64], now: i64) -> bool {
    taken
        .iter()
        .max()
        .is_none_or(|&newest| now - newest >= EVERY)
}

/// The readings no longer worth keeping: those over 31 days old, and of
/// those over two days old, all but the newest of each day.
#[must_use]
pub fn stale(taken: &[i64], now: i64) -> Vec<i64> {
    let mut newest_of_day: HashMap<i64, i64> = HashMap::new();
    for &t in taken.iter().filter(|&&t| now - t > 2 * DAY) {
        let day = t.div_euclid(DAY);
        let kept = newest_of_day.entry(day).or_insert(t);
        *kept = (*kept).max(t);
    }
    taken
        .iter()
        .copied()
        .filter(|&t| {
            now - t > 31 * DAY
                || (now - t > 2 * DAY && newest_of_day.get(&t.div_euclid(DAY)) != Some(&t))
        })
        .collect()
}

/// A table worth watching for vacuum or freeze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableHealth {
    pub schema: Box<str>,
    pub table: Box<str>,
    /// Transactions since its rows were last frozen.
    pub age: u64,
    pub live: u64,
    pub dead: u64,
    /// Since it was last vacuumed, by hand or by autovacuum.
    pub vacuumed: Option<Duration>,
    /// How often it has been vacuumed since the statistics were reset.
    pub vacuums: u64,
}

/// The settings that decide when autovacuum acts.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VacuumFacts {
    pub freeze_max: u64,
    pub scale: f64,
    pub threshold: u64,
}

/// The server's place in replication.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Replication {
    /// This server replays another's changes.
    pub upstream: Option<Upstream>,
    /// Servers replaying this one's.
    pub replicas: Vec<Replica>,
    /// The write-ahead log archive, when archiving is on.
    pub archive: Option<Archive>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upstream {
    /// How far behind the last replayed change is.
    pub lag: Option<Duration>,
    /// Changes are arriving now.
    pub receiving: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replica {
    pub name: Box<str>,
    pub state: Box<str>,
    /// `async`, `sync`, `quorum` or `potential`.
    pub sync: Box<str>,
    pub replay_lag: Option<Duration>,
    /// Its state and lag are hidden from this login.
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Archive {
    pub archived: u64,
    pub last_archived: Option<i64>,
    pub failed: u64,
    pub last_failed: Option<i64>,
}

/// Reads, the cache and temporary files.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Io {
    /// Reads found in the buffer cache, of all reads.
    pub hit: Option<f64>,
    pub temp_bytes: u64,
    pub temp_files: u64,
    pub deadlocks: u64,
    /// Since when these are counted.
    pub since: Option<i64>,
    /// Reads from disk by kind of process, most first, where the engine
    /// keeps them.
    pub reads: Option<Vec<(Box<str>, u64)>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement(id: i64, calls: u64, total_ms: f64) -> Statement {
        Statement {
            id,
            login: "app".into(),
            query: "SELECT 1".into(),
            calls,
            total_ms,
            rows: 0,
        }
    }

    fn totals(statements: Vec<Statement>, calls: u64) -> Totals {
        Totals {
            reset: Some(100),
            statements,
            hidden: Counter::default(),
            all: Counter {
                calls,
                total_ms: 0.0,
                count: 0,
            },
        }
    }

    #[test]
    fn a_span_is_what_happened_since_the_reading() {
        let then = totals(
            vec![statement(1, 100, 1_000.0), statement(2, 50, 50.0)],
            150,
        );
        let now = totals(
            vec![
                statement(1, 130, 1_600.0),
                statement(2, 50, 50.0),
                statement(3, 7, 70.0),
            ],
            187,
        );
        let since = now.since(&then.reading(1)).unwrap();
        let got: Vec<(i64, u64, f64)> = since
            .statements
            .iter()
            .map(|s| (s.id, s.calls, s.total_ms))
            .collect();
        // The first ran 30 times more, the third is new, the second didn't
        // run.
        assert_eq!(got, [(1, 30, 600.0), (3, 7, 70.0)]);
        assert_eq!(since.all.calls, 37);
    }

    #[test]
    fn a_reset_since_the_reading_gives_no_span() {
        let then = totals(vec![statement(1, 100, 1_000.0)], 100);
        let fewer = totals(vec![statement(1, 3, 1.0)], 3);
        assert!(fewer.since(&then.reading(1)).is_none());
        let moved = Totals {
            reset: Some(200),
            ..totals(vec![statement(1, 120, 1_100.0)], 120)
        };
        assert!(moved.since(&then.reading(1)).is_none());
    }

    #[test]
    fn a_statement_begun_again_counts_from_its_new_start() {
        let then = totals(vec![statement(1, 100, 1_000.0)], 100);
        let now = totals(vec![statement(1, 4, 40.0)], 104);
        let since = now.since(&then.reading(1)).unwrap();
        assert_eq!(since.statements[0].calls, 4);
    }

    #[test]
    fn a_span_starts_from_a_reading_near_its_length_ago() {
        let now = 100 * DAY;
        let taken = [now - 30 * DAY, now - 8 * DAY, now - 26 * 3_600, now - 3_600];
        assert_eq!(baseline(&taken, now, DAY), Some(now - 26 * 3_600));
        assert_eq!(baseline(&taken, now, 7 * DAY), Some(now - 8 * DAY));
        assert_eq!(baseline(&taken, now, 30 * DAY), Some(now - 30 * DAY));
        // Only an hour old: nothing for a day.
        assert_eq!(baseline(&[now - 3_600], now, DAY), None);
    }

    #[test]
    fn readings_are_kept_hourly_then_daily_then_dropped() {
        let now = 100 * DAY;
        assert!(keep_now(&[], now));
        assert!(!keep_now(&[now - 600], now));
        assert!(keep_now(&[now - 3_600], now));
        let day_five = 95 * DAY;
        let taken = [
            now - 3_600,
            now - 30 * 3_600,
            day_five + 100,
            day_five + 7_200,
            now - 40 * DAY,
        ];
        let mut gone = stale(&taken, now);
        gone.sort_unstable();
        assert_eq!(gone, [now - 40 * DAY, day_five + 100]);
    }
}
