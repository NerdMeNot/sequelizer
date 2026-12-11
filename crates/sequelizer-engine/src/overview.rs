//! A database at a glance: how big it is and where the space is, its
//! largest tables, how busy and healthy it is, and what needs attention.
//!
//! The driver reads the facts; [`Overview::attention`] decides which of
//! them a person should look at, and how soon. Words are the screen's.

use std::time::{Duration, SystemTime};

/// What the overview shows of one database.
#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub database: Box<str>,
    /// The login the window is signed in as.
    pub user: Box<str>,
    /// The database's size on disk.
    pub bytes: u64,
    /// Tables, partitioned tables counted once, outside the system's schemas.
    pub tables: u64,
    /// Schemas holding at least one of them.
    pub schemas: u64,
    /// Space by schema, largest first.
    pub by_schema: Vec<SchemaSize>,
    /// The largest tables, largest first: more than the screen shows, so
    /// readings over time can follow them.
    pub largest: Vec<TableSize>,
    pub cache: Option<Cache>,
    pub sessions: Sessions,
    pub standby: Standby,
    pub busy: Busy,
    /// Sessions others wait on, most waited on first. `None` when the
    /// login can't see other sessions' state.
    pub blocking: Option<Vec<Blocker>>,
    /// The table furthest from its last freeze.
    pub oldest_xid: Option<XidAge>,
    /// Tables with many dead rows, most first.
    pub dead: Vec<DeadRows>,
    pub unused: UnusedIndexes,
    /// When the server's activity statistics began (index use counts from
    /// then).
    pub stats_since: Option<SystemTime>,
    /// The next transaction ID, for the rate between two readings.
    pub next_xid: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaSize {
    pub name: Box<str>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSize {
    pub schema: Box<str>,
    pub name: Box<str>,
    /// The planner's estimate; `None` when never analysed.
    pub rows: Option<u64>,
    /// Table, indexes and out-of-line storage together.
    pub bytes: u64,
    /// Rows inserted since the activity statistics began.
    pub inserted: Option<u64>,
    /// Someone holds an exclusive lock on it (a migration, say): its size
    /// is the catalog's estimate, so as not to wait behind the lock.
    pub locked: bool,
}

/// How often a page was already in the server's memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    pub hits: u64,
    pub reads: u64,
    /// The memory it has for pages, as the server writes it: "128MB".
    pub buffers: Box<str>,
}

impl Cache {
    /// Hits over all lookups; `None` before any.
    #[must_use]
    pub fn ratio(&self) -> Option<f64> {
        let all = self.hits.saturating_add(self.reads);
        // Counts this large lose nothing that matters as a share.
        #[expect(clippy::cast_precision_loss, reason = "a share of two counts")]
        (all > 0).then(|| self.hits as f64 / all as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sessions {
    /// Client sessions on the whole server.
    pub total: u64,
    /// How many the server allows.
    pub max: u64,
    /// Sessions in a transaction doing nothing; `None` when the login
    /// can't see other sessions' state.
    pub idle_in_transaction: Option<u64>,
}

/// The server's place in replication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standby {
    /// Neither sends nor receives.
    Alone,
    /// A primary, with these standbys streaming from it.
    Primary(Vec<Replica>),
    /// A standby itself, replaying this far behind its primary (`None`
    /// before it has replayed anything).
    Replaying(Option<Duration>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replica {
    pub name: Box<str>,
    pub state: Box<str>,
    /// How far behind it replays; `None` when idle or not shown to this
    /// login.
    pub lag: Option<Duration>,
}

/// How much of the server's time goes to this database's statements.
#[derive(Debug, Clone, PartialEq)]
pub enum Busy {
    /// The statement statistics extension isn't installed here.
    NotInstalled,
    /// Installed, but its statistics can't be read: the server's words.
    Unreadable(Box<str>),
    Measured {
        /// Statement time over wall time: how many sessions were busy,
        /// on average.
        busy: f64,
        /// Over how long.
        over: Duration,
        /// The statement taking the most time.
        top: Option<TopStatement>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TopStatement {
    /// `None` when the login may not see others' statements.
    pub text: Option<Box<str>>,
    pub calls: u64,
    /// Its share of all statement time, 0 to 1.
    pub share: f64,
    pub mean_ms: f64,
}

/// A session others wait on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub pid: i32,
    pub application: Box<str>,
    /// "idle in transaction", "active", …
    pub state: Box<str>,
    /// How long it has been in that state.
    pub for_: Option<Duration>,
    /// Sessions waiting on it.
    pub waiting: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XidAge {
    pub schema: Box<str>,
    pub table: Box<str>,
    /// Transactions since its rows were last frozen.
    pub age: u64,
    /// The age at which the server vacuums it to freeze, whatever else.
    pub freeze_max_age: u64,
}

impl XidAge {
    /// Past this many transactions the server stops taking writes.
    pub const WRAPAROUND: u64 = 2_000_000_000;

    /// How far to wraparound, 0 to 1.
    #[must_use]
    pub fn share(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "a share of two counts")]
        let share = self.age as f64 / Self::WRAPAROUND as f64;
        share
    }

    /// Days left before wraparound at `per_day` transactions a day.
    #[must_use]
    pub fn days_left(&self, per_day: f64) -> Option<f64> {
        #[expect(clippy::cast_precision_loss, reason = "a count of days")]
        let left = Self::WRAPAROUND.saturating_sub(self.age) as f64;
        (per_day > 0.0).then(|| left / per_day)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadRows {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub dead: u64,
    pub live: u64,
}

impl DeadRows {
    /// Dead over all rows, 0 to 1.
    #[must_use]
    pub fn share(&self) -> f64 {
        let all = self.dead.saturating_add(self.live).max(1);
        #[expect(clippy::cast_precision_loss, reason = "a share of two counts")]
        let share = self.dead as f64 / all as f64;
        share
    }
}

/// Indexes never scanned since the statistics began, that enforce
/// nothing (not unique, not a constraint's).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnusedIndexes {
    pub count: u64,
    pub bytes: u64,
    /// The largest few: schema, table, index, bytes.
    pub largest: Vec<UnusedIndex>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedIndex {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub name: Box<str>,
    pub bytes: u64,
}

/// How soon something needs a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Now: writes wait, or the server will stop taking them.
    Urgent,
    /// This week.
    Soon,
    /// When there is time.
    Tidy,
}

/// One thing that needs attention; the screen words it from the
/// overview's facts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Signal {
    /// `blocking[index]` has sessions waiting on it.
    Blocking(usize),
    /// The oldest table is this far to wraparound, with days left at the
    /// rate between readings, if known.
    Wraparound { days_left: Option<f64> },
    /// One statement takes much of the database's time.
    HeavyStatement,
    /// `dead[index]` is mostly dead rows.
    DeadRows(usize),
    /// Indexes cost writes and space and are never read.
    UnusedIndexes,
    /// `replicas[index]` replays far behind (or, on a standby, this
    /// server does: `None`).
    ReplicaLag(Option<usize>),
}

/// Thresholds, each the point where a person should hear about it.
const WRAPAROUND_URGENT: f64 = 0.5;
const HEAVY_SHARE: f64 = 0.3;
const HEAVY_CALLS: u64 = 100;
const DEAD_SHARE: f64 = 0.2;
const DEAD_ROWS: u64 = 10_000;
const LAG: Duration = Duration::from_secs(60);
/// Index use is worth judging only after statistics have run this long.
const UNUSED_AFTER: Duration = Duration::from_hours(7 * 24);

impl Overview {
    /// What needs attention, most urgent first. `xids_per_day` is the
    /// rate between two readings, when there are two.
    #[must_use]
    pub fn attention(&self, xids_per_day: Option<f64>, now: SystemTime) -> Vec<(Level, Signal)> {
        let mut found = Vec::new();
        for (index, blocker) in self.blocking.iter().flatten().enumerate() {
            if blocker.waiting > 0 {
                found.push((Level::Urgent, Signal::Blocking(index)));
            }
        }
        if let Some(oldest) = &self.oldest_xid {
            let days_left = xids_per_day.and_then(|rate| oldest.days_left(rate));
            let level = if oldest.share() >= WRAPAROUND_URGENT {
                Some(Level::Urgent)
            } else if oldest.age > oldest.freeze_max_age.saturating_mul(2) {
                // Forced freezing has been due a long while and hasn't kept up.
                Some(Level::Soon)
            } else {
                None
            };
            if let Some(level) = level {
                found.push((level, Signal::Wraparound { days_left }));
            }
        }
        match &self.standby {
            Standby::Primary(replicas) => {
                for (index, replica) in replicas.iter().enumerate() {
                    if replica.lag.is_some_and(|lag| lag >= LAG) {
                        found.push((Level::Soon, Signal::ReplicaLag(Some(index))));
                    }
                }
            }
            Standby::Replaying(Some(lag)) if *lag >= LAG => {
                found.push((Level::Soon, Signal::ReplicaLag(None)));
            }
            Standby::Replaying(_) | Standby::Alone => {}
        }
        if let Busy::Measured { top: Some(top), .. } = &self.busy
            && top.share >= HEAVY_SHARE
            && top.calls >= HEAVY_CALLS
        {
            found.push((Level::Soon, Signal::HeavyStatement));
        }
        for (index, dead) in self.dead.iter().enumerate() {
            if dead.dead >= DEAD_ROWS && dead.share() >= DEAD_SHARE {
                found.push((Level::Soon, Signal::DeadRows(index)));
            }
        }
        let long_enough = self
            .stats_since
            .and_then(|since| now.duration_since(since).ok())
            .is_some_and(|running| running >= UNUSED_AFTER);
        if self.unused.count > 0 && long_enough {
            found.push((Level::Tidy, Signal::UnusedIndexes));
        }
        // Stable: within a level, in the order found.
        found.sort_by_key(|(level, _)| *level);
        found
    }
}

/// A reading kept between visits, for what changed since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub at: SystemTime,
    pub bytes: u64,
    pub next_xid: Option<u64>,
    /// The largest tables then: schema, name, bytes, rows inserted.
    pub tables: Vec<TableReading>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableReading {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub bytes: u64,
    pub inserted: Option<u64>,
}

/// Growth a day between an earlier reading and now.
#[derive(Debug, Clone, PartialEq)]
pub struct Growth {
    /// Over how long it was measured.
    pub over: Duration,
    /// Bytes a day, the database as a whole (negative when it shrank).
    pub bytes_per_day: f64,
    /// Transactions a day.
    pub xids_per_day: Option<f64>,
    /// Rows inserted a day, by table: schema, name.
    pub inserted_per_day: Vec<(Box<str>, Box<str>, f64)>,
}

/// Readings closer together than this say little about a day.
pub const GROWTH_AFTER: Duration = Duration::from_secs(3600);

impl Overview {
    /// This overview as a reading to keep.
    #[must_use]
    pub fn reading(&self, at: SystemTime) -> Reading {
        Reading {
            at,
            bytes: self.bytes,
            next_xid: self.next_xid,
            tables: self
                .largest
                .iter()
                .map(|t| TableReading {
                    schema: Box::clone(&t.schema),
                    name: Box::clone(&t.name),
                    bytes: t.bytes,
                    inserted: t.inserted,
                })
                .collect(),
        }
    }

    /// Growth since `before`, read at least [`GROWTH_AFTER`] earlier.
    /// Counters that went backwards (statistics reset, a restored server)
    /// say nothing and are left out.
    #[must_use]
    pub fn growth(&self, before: &Reading, now: SystemTime) -> Option<Growth> {
        let over = now.duration_since(before.at).ok()?;
        if over < GROWTH_AFTER {
            return None;
        }
        let days = over.as_secs_f64() / 86_400.0;
        #[expect(clippy::cast_precision_loss, reason = "sizes as rates")]
        let bytes_per_day = (self.bytes as f64 - before.bytes as f64) / days;
        let xids_per_day = self
            .next_xid
            .zip(before.next_xid)
            .filter(|(now, then)| now >= then)
            .map(|(now, then)| {
                #[expect(clippy::cast_precision_loss, reason = "counts as rates")]
                let rate = (now - then) as f64 / days;
                rate
            });
        let inserted_per_day = self
            .largest
            .iter()
            .filter_map(|table| {
                let then = before
                    .tables
                    .iter()
                    .find(|t| t.schema == table.schema && t.name == table.name)?;
                let (now, then) = (table.inserted?, then.inserted?);
                #[expect(clippy::cast_precision_loss, reason = "counts as rates")]
                let rate = (now.checked_sub(then)?) as f64 / days;
                Some((Box::clone(&table.schema), Box::clone(&table.name), rate))
            })
            .collect();
        Some(Growth {
            over,
            bytes_per_day,
            xids_per_day,
            inserted_per_day,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet() -> Overview {
        Overview {
            database: "shop".into(),
            user: "app".into(),
            bytes: 1_000_000,
            tables: 3,
            schemas: 1,
            by_schema: vec![],
            largest: vec![TableSize {
                schema: "public".into(),
                name: "orders".into(),
                rows: Some(10),
                bytes: 800_000,
                inserted: Some(1_000),
                locked: false,
            }],
            cache: None,
            sessions: Sessions {
                total: 3,
                max: 100,
                idle_in_transaction: Some(0),
            },
            standby: Standby::Alone,
            busy: Busy::NotInstalled,
            blocking: Some(vec![]),
            oldest_xid: None,
            dead: vec![],
            unused: UnusedIndexes::default(),
            stats_since: None,
            next_xid: Some(5_000),
        }
    }

    const DAY: Duration = Duration::from_hours(24);

    #[test]
    fn a_quiet_database_needs_nothing() {
        assert_eq!(quiet().attention(None, SystemTime::now()), []);
    }

    #[test]
    fn what_needs_attention_comes_most_urgent_first() {
        let now = SystemTime::now();
        let overview = Overview {
            unused: UnusedIndexes {
                count: 2,
                bytes: 10,
                largest: vec![],
            },
            stats_since: now.checked_sub(DAY * 41),
            dead: vec![
                DeadRows {
                    schema: "public".into(),
                    table: "few".into(),
                    dead: 900,
                    live: 100,
                },
                DeadRows {
                    schema: "public".into(),
                    table: "events".into(),
                    dead: 30_000,
                    live: 70_000,
                },
            ],
            blocking: Some(vec![Blocker {
                pid: 4121,
                application: "admin".into(),
                state: "idle in transaction".into(),
                for_: Some(Duration::from_secs(372)),
                waiting: 3,
            }]),
            oldest_xid: Some(XidAge {
                schema: "audit".into(),
                table: "events".into(),
                age: 1_400_000_000,
                freeze_max_age: 200_000_000,
            }),
            busy: Busy::Measured {
                busy: 1.8,
                over: DAY,
                top: Some(TopStatement {
                    text: None,
                    calls: 6_000,
                    share: 0.41,
                    mean_ms: 230.0,
                }),
            },
            ..quiet()
        };
        let found = overview.attention(Some(10_000_000.0), now);
        assert_eq!(
            found,
            [
                (Level::Urgent, Signal::Blocking(0)),
                (
                    Level::Urgent,
                    Signal::Wraparound {
                        days_left: Some(60.0)
                    }
                ),
                (Level::Soon, Signal::HeavyStatement),
                // Few dead rows, however large a share, aren't worth it.
                (Level::Soon, Signal::DeadRows(1)),
                (Level::Tidy, Signal::UnusedIndexes),
            ]
        );
    }

    #[test]
    fn index_use_is_judged_only_once_statistics_have_run_a_week() {
        let now = SystemTime::now();
        let overview = Overview {
            unused: UnusedIndexes {
                count: 1,
                bytes: 10,
                largest: vec![],
            },
            stats_since: now.checked_sub(DAY * 2),
            ..quiet()
        };
        assert_eq!(overview.attention(None, now), []);
        // Nor when the server doesn't say when they began.
        let unknown = Overview {
            stats_since: None,
            ..overview
        };
        assert_eq!(unknown.attention(None, now), []);
    }

    #[test]
    fn a_lagging_standby_and_a_slow_replay_both_need_attention() {
        let lagging = Overview {
            standby: Standby::Primary(vec![
                Replica {
                    name: "ok".into(),
                    state: "streaming".into(),
                    lag: Some(Duration::from_secs(1)),
                },
                Replica {
                    name: "behind".into(),
                    state: "streaming".into(),
                    lag: Some(Duration::from_secs(600)),
                },
            ]),
            ..quiet()
        };
        assert_eq!(
            lagging.attention(None, SystemTime::now()),
            [(Level::Soon, Signal::ReplicaLag(Some(1)))]
        );
        let replaying = Overview {
            standby: Standby::Replaying(Some(Duration::from_secs(90))),
            ..quiet()
        };
        assert_eq!(
            replaying.attention(None, SystemTime::now()),
            [(Level::Soon, Signal::ReplicaLag(None))]
        );
    }

    #[test]
    fn growth_is_measured_against_a_reading_an_hour_or_more_old() {
        let now = SystemTime::now();
        let overview = quiet();
        let recent = Reading {
            at: now - Duration::from_secs(600),
            ..overview.reading(now)
        };
        assert_eq!(overview.growth(&recent, now), None);
        let day_ago = Reading {
            at: now - DAY * 2,
            bytes: 800_000,
            next_xid: Some(1_000),
            tables: vec![TableReading {
                schema: "public".into(),
                name: "orders".into(),
                bytes: 700_000,
                inserted: Some(600),
            }],
        };
        let growth = overview.growth(&day_ago, now).unwrap();
        assert!((growth.bytes_per_day - 100_000.0).abs() < 1.0);
        assert!((growth.xids_per_day.unwrap() - 2_000.0).abs() < 0.01);
        assert_eq!(growth.inserted_per_day.len(), 1);
        assert!((growth.inserted_per_day[0].2 - 200.0).abs() < 0.01);
        // After a statistics reset the counters went back: no rate.
        let reset = Reading {
            tables: vec![TableReading {
                inserted: Some(5_000),
                ..day_ago.tables[0].clone()
            }],
            next_xid: Some(9_000),
            ..day_ago
        };
        let growth = overview.growth(&reset, now).unwrap();
        assert_eq!(growth.inserted_per_day, []);
        assert_eq!(growth.xids_per_day, None);
    }

    #[test]
    fn shares_of_wraparound_dead_rows_and_cache() {
        let oldest = XidAge {
            schema: "s".into(),
            table: "t".into(),
            age: 1_000_000_000,
            freeze_max_age: 200_000_000,
        };
        assert!((oldest.share() - 0.5).abs() < 1e-9);
        assert_eq!(oldest.days_left(0.0), None);
        let cache = Cache {
            hits: 99,
            reads: 1,
            buffers: "128MB".into(),
        };
        assert_eq!(cache.ratio(), Some(0.99));
        let none = Cache {
            hits: 0,
            reads: 0,
            buffers: "128MB".into(),
        };
        assert_eq!(none.ratio(), None);
    }
}
