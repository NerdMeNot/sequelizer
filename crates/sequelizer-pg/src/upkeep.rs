//! The server's housekeeping, for Admin's overview and Maintenance: what
//! needs vacuuming, freezing or analysing, each with its exact SQL, the
//! lock it takes and what that does to others, and whether this login may
//! run it. Read from statistics and the catalog (`pg_stat_user_tables`,
//! `age(relfrozenxid)`, `pg_stat_replication`); no table row is read.
//!
//! A job runs on a connection of its own, opened for it, so Admin keeps
//! working while it runs and closing Admin ends it.

use std::time::Duration;

use sequelizer_engine::Version;
use sequelizer_engine::admin::{
    Dead, Job, Note, Oldest, Progress, Replicas, Upkeep, Urgency, Work, WorkKind,
};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::ddl::name;
use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Result, Server};

/// Where the numbers come from, said under the overview.
pub const SOURCES: &str = "pg_stat_activity and pg_blocking_pids() (sessions), age(relfrozenxid) \
     and autovacuum_freeze_max_age (freezing), pg_stat_user_tables (dead rows, statistics), \
     pg_stat_replication (replicas). Read every 10 s while the overview is shown.";

/// The point at which the server stops taking writes to protect itself:
/// about 2³¹ transactions.
const WRAPAROUND: f64 = 2_147_483_648.0;

/// From this age on, freezing comes before anything else.
const FREEZE_NOW: u64 = 1_200_000_000;

/// Fewer dead rows than this are never worth a job.
const DEAD_MIN: u64 = 10_000;

/// The most jobs listed.
const JOBS: usize = 12;

/// The tables worth a job: many dead rows, old unfrozen rows, or stale
/// statistics. `{may}` is the version's test of whether this login may
/// maintain the table.
const TABLES: &str = "SELECT n.nspname::text, c.relname::text, s.n_live_tup, s.n_dead_tup,
        s.n_mod_since_analyze, (s.last_analyze IS NULL AND s.last_autoanalyze IS NULL),
        pg_catalog.age(c.relfrozenxid)::int8, pg_catalog.pg_table_size(c.oid),
        EXISTS (SELECT 1 FROM pg_catalog.unnest(c.reloptions) o
                WHERE o LIKE 'autovacuum_vacuum_scale_factor=%'),
        {may}
     FROM pg_catalog.pg_stat_user_tables s
     JOIN pg_catalog.pg_class c ON c.oid = s.relid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE c.relkind IN ('r', 'm')
       AND (s.n_dead_tup >= 10000
            OR pg_catalog.age(c.relfrozenxid)
               > pg_catalog.current_setting('autovacuum_freeze_max_age')::int8 * 3 / 4
            OR (s.last_analyze IS NULL AND s.last_autoanalyze IS NULL AND s.n_live_tup > 0)
            OR s.n_mod_since_analyze > GREATEST(1000, s.n_live_tup / 5))
     ORDER BY s.n_dead_tup DESC, c.oid
     LIMIT 100";

/// Superuser, or the table's owner's rights; from 17, MAINTAIN too.
const MAY: &str = "(SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)
        OR pg_catalog.pg_has_role(c.relowner, 'USAGE')";
const MAY_17: &str = "(SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)
        OR pg_catalog.pg_has_role(c.relowner, 'USAGE')
        OR pg_catalog.has_table_privilege(c.oid, 'MAINTAIN')";

/// The database's age, the autovacuum settings that decide when it acts,
/// and the table that holds the database's age back.
const FACTS: &str = "SELECT pg_catalog.age(d.datfrozenxid)::int8,
        pg_catalog.current_setting('autovacuum_freeze_max_age')::int8,
        pg_catalog.current_setting('autovacuum_vacuum_scale_factor')::float8,
        pg_catalog.current_setting('autovacuum_vacuum_threshold')::int8,
        pg_catalog.current_setting('idle_in_transaction_session_timeout') = '0',
        (SELECT n.nspname || '.' || c.relname FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'm') ORDER BY pg_catalog.age(c.relfrozenxid) DESC LIMIT 1)
     FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database()";

/// Each replica: its name, how far behind its replay is, and its state
/// (`NULL` when this login may not see it).
const REPLICAS: &str =
    "SELECT r.application_name, extract(epoch FROM r.replay_lag)::float8, r.state
     FROM pg_catalog.pg_stat_replication r";

const PROGRESS: &str = "SELECT p.phase, p.heap_blks_scanned, p.heap_blks_total
     FROM pg_catalog.pg_stat_progress_vacuum p WHERE p.pid = $1
     UNION ALL
     SELECT p.phase, p.sample_blks_scanned, p.sample_blks_total
     FROM pg_catalog.pg_stat_progress_analyze p WHERE p.pid = $1";

/// One table's facts, as read.
#[derive(Debug, Clone, Default)]
struct Table {
    schema: String,
    name: String,
    live: u64,
    dead: u64,
    changed: u64,
    never_analyzed: bool,
    age: u64,
    bytes: u64,
    /// It has its own autovacuum scale factor.
    tuned: bool,
    may: bool,
}

/// The database's facts, as read.
#[derive(Debug, Clone, Copy)]
struct Facts {
    age: u64,
    freeze_max: u64,
    scale: f64,
    threshold: u64,
    idle_timeout_off: bool,
}

/// The statement a job runs, as the person is shown it.
#[must_use]
pub fn work_sql(work: &Work) -> String {
    let table = format!("{}.{}", name(&work.schema), name(&work.table));
    match work.kind {
        WorkKind::Freeze => format!("VACUUM (FREEZE, VERBOSE) {table};"),
        WorkKind::Vacuum => format!("VACUUM (ANALYZE, VERBOSE) {table};"),
        WorkKind::Analyze => format!("ANALYZE (VERBOSE) {table};"),
        WorkKind::Sooner => {
            format!("ALTER TABLE {table} SET (autovacuum_vacuum_scale_factor = 0.02);")
        }
    }
}

impl Server {
    /// What needs doing on this database, and the facts the overview
    /// shows. One round trip.
    pub async fn upkeep(&self) -> Result<Upkeep> {
        let tables = TABLES.replace(
            "{may}",
            if self.version() >= Version::new(17, 0) {
                MAY_17
            } else {
                MAY
            },
        );
        let (tables, facts, replicas) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(&tables, &[]),
                    self.client.query_typed(FACTS, &[]),
                    self.client.query_typed(REPLICAS, &[]),
                )?)
            })
            .await?;
        let tables = tables.iter().map(table).collect::<Result<Vec<_>>>()?;
        let Some(row) = facts.first() else {
            return Ok(Upkeep::default());
        };
        let facts = Facts {
            age: unsigned(row.try_get(0)?).unwrap_or(0),
            freeze_max: unsigned(row.try_get(1)?).unwrap_or(200_000_000),
            scale: row.try_get(2)?,
            threshold: unsigned(row.try_get(3)?).unwrap_or(50),
            idle_timeout_off: row.try_get::<_, Option<bool>>(4)?.unwrap_or(false),
        };
        let oldest_table: Option<String> = row.try_get(5)?;
        Ok(upkeep(
            &tables,
            facts,
            oldest_table,
            read_replicas(&replicas)?,
        ))
    }

    /// The server's id for this session, so Admin can follow a job it
    /// runs and stop it.
    pub async fn backend_pid(&self) -> Result<i32> {
        let row = self
            .client
            .query_one("SELECT pg_catalog.pg_backend_pid()", &[])
            .await?;
        Ok(row.try_get(0)?)
    }

    /// Runs one job. No statement timeout: a vacuum of a large table takes
    /// hours. A lock it can't get within ten seconds fails it instead of
    /// queueing others behind it, and the server notices within two
    /// seconds if Admin goes away, and stops.
    pub async fn run_work(&self, work: &Work) -> Result<()> {
        self.client
            .batch_execute(
                "SET statement_timeout = 0; SET lock_timeout = '10s';
                 SET client_connection_check_interval = '2s'",
            )
            .await?;
        self.client.batch_execute(&work_sql(work)).await?;
        Ok(())
    }

    /// How far session `pid`'s vacuum or analyze has got, if it is
    /// running one.
    pub async fn progress(&self, pid: i32) -> Result<Option<Progress>> {
        let by: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 1] = [(&pid, Type::INT4)];
        let rows = self
            .guarded(async { Ok(self.client.query_typed(PROGRESS, &by).await?) })
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(Some(Progress {
            phase: row
                .try_get::<_, Option<String>>(0)?
                .unwrap_or_default()
                .into(),
            done: unsigned(row.try_get(1)?).unwrap_or(0),
            total: unsigned(row.try_get(2)?).unwrap_or(0),
        }))
    }
}

fn table(row: &Row) -> Result<Table> {
    let count = |i: usize| -> Result<u64> { Ok(unsigned(row.try_get(i)?).unwrap_or(0)) };
    Ok(Table {
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        live: count(2)?,
        dead: count(3)?,
        changed: count(4)?,
        never_analyzed: row.try_get::<_, Option<bool>>(5)?.unwrap_or(false),
        age: count(6)?,
        bytes: count(7)?,
        tuned: row.try_get::<_, Option<bool>>(8)?.unwrap_or(false),
        may: row.try_get::<_, Option<bool>>(9)?.unwrap_or(false),
    })
}

fn read_replicas(rows: &[Row]) -> Result<Replicas> {
    let count = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    if count == 0 {
        return Ok(Replicas::None);
    }
    let mut seen: Vec<(String, Option<Duration>)> = Vec::new();
    for row in rows {
        let state: Option<String> = row.try_get(2)?;
        if state.is_some() {
            let name: Option<String> = row.try_get(0)?;
            seen.push((name.unwrap_or_default(), seconds(row.try_get(1)?)));
        }
    }
    Ok(seen.into_iter().max_by_key(|(_, behind)| *behind).map_or(
        Replicas::Hidden(count),
        |(name, behind)| Replicas::Lag {
            count,
            name: name.into(),
            behind,
        },
    ))
}

/// The jobs and facts, from what was read.
fn upkeep(
    tables: &[Table],
    facts: Facts,
    oldest_table: Option<String>,
    replicas: Replicas,
) -> Upkeep {
    let mut jobs: Vec<Job> = tables.iter().flat_map(|t| jobs_for(t, facts)).collect();
    // Stable: within an urgency, the order read (most dead rows first).
    jobs.sort_by_key(|job| job.urgency);
    jobs.truncate(JOBS);
    let dead = tables
        .iter()
        .filter(|t| t.dead >= DEAD_MIN)
        .max_by_key(|t| t.dead)
        .map(|t| Dead {
            table: format!("{}.{}", t.schema, t.name).into(),
            rows: t.dead,
            percent: percent(t.dead, t.live + t.dead),
            bytes: share_of(t.bytes, t.dead, t.live + t.dead),
        });
    Upkeep {
        jobs,
        oldest: Some(Oldest {
            age: facts.age,
            table: oldest_table.map(Into::into),
            share: f64_of(facts.age) / WRAPAROUND,
            overdue: facts.age > facts.freeze_max,
        }),
        dead,
        replicas,
        setting: facts.idle_timeout_off.then(|| Note {
            urgency: Urgency::Soon,
            title: "Stop idle transactions holding locks".into(),
            why: "idle_in_transaction_session_timeout is 0 (off): a transaction left open holds \
                  its locks until its session ends. 5 min is a common choice."
                .into(),
            sql: "ALTER SYSTEM SET idle_in_transaction_session_timeout = '5min';".into(),
        }),
    }
}

/// What one table needs: freezing, vacuuming (and vacuuming sooner from
/// now on), or only analysing.
fn jobs_for(t: &Table, f: Facts) -> Vec<Job> {
    let job = |kind, urgency, title: String, why: String| {
        let work = Work {
            kind,
            schema: t.schema.as_str().into(),
            table: t.name.as_str().into(),
        };
        let (lock, impact) = lock_of(kind);
        Job {
            urgency,
            sql: work_sql(&work).into(),
            work,
            title: title.into(),
            why: why.into(),
            lock: lock.into(),
            impact: impact.into(),
            may: t.may,
        }
    };
    let shown = format!("{}.{}", t.schema, t.name);
    let mut jobs = Vec::new();
    if t.age * 4 > f.freeze_max * 3 {
        let urgency = if t.age >= FREEZE_NOW {
            Urgency::Now
        } else if t.age > f.freeze_max {
            Urgency::ThisWeek
        } else {
            Urgency::Soon
        };
        jobs.push(job(
            WorkKind::Freeze,
            urgency,
            format!("Freeze {shown}"),
            format!(
                "Transaction age {}, {:.1}× autovacuum_freeze_max_age. At about 2.1 billion the \
                 server stops accepting writes until it is vacuumed. {} heap.",
                grouped(t.age),
                f64_of(t.age) / f64_of(f.freeze_max.max(1)),
                bytes(t.bytes)
            ),
        ));
    }
    let threshold = f.threshold + scaled(t.live, f.scale);
    if t.dead >= DEAD_MIN && t.dead * 10 >= t.live {
        let pct = percent(t.dead, t.live + t.dead);
        let urgency = if t.dead >= threshold || pct >= 20 {
            Urgency::Soon
        } else {
            Urgency::Tidy
        };
        jobs.push(job(
            WorkKind::Vacuum,
            urgency,
            format!("Vacuum {shown}"),
            format!(
                "{} dead rows ({pct}% of {}), about {}. Autovacuum starts on this table at {} \
                 dead rows. Analyze refreshes the planner's statistics too.",
                grouped(t.dead),
                grouped(t.live + t.dead),
                bytes(share_of(t.bytes, t.dead, t.live + t.dead)),
                grouped(threshold)
            ),
        ));
        if t.live >= 1_000_000 && !t.tuned && f.scale >= 0.1 {
            jobs.push(job(
                WorkKind::Sooner,
                Urgency::Tidy,
                format!("Vacuum {shown} sooner from now on"),
                format!(
                    "With autovacuum_vacuum_scale_factor {}, autovacuum waits for {} dead rows \
                     here. 0.02 starts it at {}.",
                    f.scale,
                    grouped(threshold),
                    grouped(f.threshold + scaled(t.live, 0.02))
                ),
            ));
        }
    } else if let Some((urgency, why)) = stale(t) {
        jobs.push(job(
            WorkKind::Analyze,
            urgency,
            format!("Analyze {shown}"),
            why,
        ));
    }
    jobs
}

/// Whether a table's statistics are missing or behind, and why.
fn stale(t: &Table) -> Option<(Urgency, String)> {
    if t.never_analyzed && t.live >= 1_000 {
        Some((
            Urgency::Soon,
            "Never analysed: the planner guesses its row counts and may pick slow plans."
                .to_owned(),
        ))
    } else if t.live > 0 && t.changed > (t.live / 5).max(1_000) {
        Some((
            Urgency::Tidy,
            format!(
                "{} rows changed since its statistics were taken ({}% of {}).",
                grouped(t.changed),
                percent(t.changed, t.live),
                grouped(t.live)
            ),
        ))
    } else {
        None
    }
}

/// The lock a job takes, and what it does to others.
const fn lock_of(kind: WorkKind) -> (&'static str, &'static str) {
    match kind {
        WorkKind::Freeze => (
            "SHARE UPDATE EXCLUSIVE",
            "Reads and writes continue. Blocks other vacuums, ANALYZE and ALTER TABLE on this \
             table. Reads the whole table: on a large one, hours of IO.",
        ),
        WorkKind::Vacuum => (
            "SHARE UPDATE EXCLUSIVE",
            "Reads and writes continue. Frees space for reuse; the file doesn't shrink.",
        ),
        WorkKind::Analyze => (
            "SHARE UPDATE EXCLUSIVE",
            "Reads a sample of the table; reads and writes continue.",
        ),
        WorkKind::Sooner => (
            "SHARE UPDATE EXCLUSIVE (brief)",
            "A catalog change: milliseconds once it has the lock.",
        ),
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts shown as ratios; a rounding in the 16th digit can't be seen"
)]
const fn f64_of(n: u64) -> f64 {
    n as f64
}

/// `n × scale`, rounded down; never negative.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a non-negative product of a row count, clamped to u64"
)]
fn scaled(n: u64, scale: f64) -> u64 {
    let product = (f64_of(n) * scale).floor();
    if product.is_finite() && product > 0.0 {
        product.min(f64_of(u64::MAX)) as u64
    } else {
        0
    }
}

fn percent(part: u64, whole: u64) -> u64 {
    part.saturating_mul(100).checked_div(whole).unwrap_or(0)
}

/// `part / whole` of `total`.
fn share_of(total: u64, part: u64, whole: u64) -> u64 {
    if whole == 0 {
        0
    } else {
        u64::try_from(u128::from(total) * u128::from(part) / u128::from(whole)).unwrap_or(u64::MAX)
    }
}

/// `1,234,567`.
pub(crate) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    digits
        .chars()
        .enumerate()
        .fold(String::with_capacity(len + len / 3), |mut out, (i, c)| {
            if i > 0 && (len - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
            out
        })
}

/// `1.2 GB`, `640 MB`.
pub(crate) fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "kB", "MB", "GB", "TB"];
    let (value, unit) = UNITS
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, unit)| {
            let size = 1024_u64.checked_pow(u32::try_from(i).ok()?)?;
            (n >= size).then(|| (f64_of(n) / f64_of(size), *unit))
        })
        .unwrap_or((0.0, "bytes"));
    if unit == "bytes" {
        format!("{n} bytes")
    } else if value < 10.0 {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            age: 1_340_000_000,
            freeze_max: 200_000_000,
            scale: 0.2,
            threshold: 50,
            idle_timeout_off: true,
        }
    }

    fn table(name: &str, f: impl FnOnce(&mut Table)) -> Table {
        let mut t = Table {
            schema: "public".into(),
            name: name.into(),
            live: 1000,
            bytes: 8192,
            may: true,
            ..Table::default()
        };
        f(&mut t);
        t
    }

    #[test]
    fn freezing_comes_first_and_says_how_close_wraparound_is() {
        let tables = [
            table("order_events", |t| {
                t.live = 61_000_000;
                t.dead = 14_000_000;
                t.bytes = 64 << 30;
            }),
            table("events", |t| {
                t.schema = "audit".into();
                t.age = 1_340_000_000;
                t.bytes = 300 << 30;
            }),
        ];
        let up = upkeep(
            &tables,
            facts(),
            Some("audit.events".into()),
            Replicas::None,
        );
        let titles: Vec<&str> = up.jobs.iter().map(|j| &*j.title).collect();
        assert_eq!(
            titles,
            [
                "Freeze audit.events",
                "Vacuum public.order_events",
                "Vacuum public.order_events sooner from now on"
            ]
        );
        let freeze = &up.jobs[0];
        assert_eq!(freeze.urgency, Urgency::Now);
        assert_eq!(&*freeze.sql, "VACUUM (FREEZE, VERBOSE) audit.events;");
        assert!(
            freeze
                .why
                .starts_with("Transaction age 1,340,000,000, 6.7×")
        );
        let vacuum = &up.jobs[1];
        assert_eq!(vacuum.urgency, Urgency::Soon);
        assert!(
            vacuum
                .why
                .starts_with("14,000,000 dead rows (18% of 75,000,000), about 12 GB.")
        );
        assert!(
            up.jobs[2]
                .sql
                .ends_with("SET (autovacuum_vacuum_scale_factor = 0.02);")
        );
        let dead = up.dead.unwrap();
        assert_eq!((&*dead.table, dead.percent), ("public.order_events", 18));
        let oldest = up.oldest.unwrap();
        assert!(oldest.overdue && (oldest.share - 0.624).abs() < 0.001);
        assert!(up.setting.is_some());
    }

    #[test]
    fn few_dead_rows_are_left_to_autovacuum_and_stale_statistics_get_an_analyze() {
        let tables = [
            table("quiet", |t| t.dead = 9_999),
            table("fresh", |t| t.never_analyzed = true),
            table("tiny", |t| {
                t.never_analyzed = true;
                t.live = 999;
            }),
            table("Mixed Case", |t| t.changed = 5_000),
        ];
        let up = upkeep(
            &tables,
            Facts {
                age: 1_000,
                idle_timeout_off: false,
                ..facts()
            },
            None,
            Replicas::None,
        );
        let sql: Vec<&str> = up.jobs.iter().map(|j| &*j.sql).collect();
        assert_eq!(
            sql,
            [
                "ANALYZE (VERBOSE) public.fresh;",
                "ANALYZE (VERBOSE) public.\"Mixed Case\";"
            ]
        );
        assert!(up.dead.is_none() && up.setting.is_none());
        assert!(!up.oldest.unwrap().overdue);
    }

    #[test]
    fn sizes_and_counts_read_the_way_people_write_them() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(bytes(512), "512 bytes");
        assert_eq!(bytes(1_288_490_189), "1.2 GB");
        assert_eq!(bytes(640 << 20), "640 MB");
        assert_eq!(scaled(61_000_000, 0.2), 12_200_000);
    }
}
