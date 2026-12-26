//! Tries an index where nothing depends on it. Making one can't be rolled
//! back here, so it is made on a copy: a temporary table with the table's
//! name and rows, which only this session sees and which ends with it. The
//! query is timed on that before and after, with values the columns hold.
//! The table itself is only read.
//!
//! Two ways of a query are held together by running both, read-only, and
//! holding what each row came to against the other's as they arrive.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

use sequelizer_engine::optimise::{
    CantTry, Comparison, Query, Same, Trial, TrialStep, Tried, median,
};

use super::{LONG, Samples, index_name, index_on, pages, values_of};
use crate::ai::{acts, brings_nothing};
use crate::line::texts;
use crate::plan::listed_plan;
use crate::rows::number;
use crate::sql::{body, is_query, literal, name, whole_table};
use crate::tidy::{count, filled, parameters};
use crate::{Error, MAIN, MySql, Result, refused};

/// How often a query is run, and the runs that are enough once it has
/// taken long.
const RUNS: usize = 20;
const ENOUGH: usize = 3;
const LONG_ENOUGH: Duration = Duration::from_secs(10);
/// The other queries are run this often each.
const OTHER_RUNS: usize = 3;
/// How many different values two ways of a query are run with.
const TIMES: usize = 6;
/// A table with more rows than this isn't copied.
const MOST: u64 = 5_000_000;
const RUN: Duration = Duration::from_secs(30);
const BUILD: Duration = Duration::from_secs(120);
/// What the copy is called until it takes the table's name.
const COPY: &str = "sequelizer_try";

/// A statement with values for each run of it.
struct Ready(Vec<String>);

impl Ready {
    fn run(&self, at: usize) -> &str {
        let at = at % self.0.len().max(1);
        self.0.get(at).map_or("", String::as_str)
    }
}

impl MySql {
    /// Tries `trial`, saying how far it has got as it goes, until `stop`.
    /// For a connection of its own: whatever happens, the copy goes with
    /// it at the latest.
    pub fn try_index(
        &self,
        trial: &Trial,
        say: &mut dyn FnMut(TrialStep),
        stop: &dyn Fn() -> bool,
    ) -> Result<Tried> {
        self.person
            .run("SET SESSION lock_wait_timeout = 3, innodb_lock_wait_timeout = 3")?;
        let tried = self.tried(trial, say, stop);
        say(TrialStep::Undoing);
        let undone = [COPY, &trial.table]
            .map(|table| {
                format!(
                    "DROP TEMPORARY TABLE IF EXISTS {}",
                    whole_table(MAIN, table)
                )
            })
            .iter()
            .try_for_each(|sql| self.person.run(sql).map(drop));
        let tried = tried?;
        undone?;
        Ok(tried)
    }

    fn tried(
        &self,
        trial: &Trial,
        say: &mut dyn FnMut(TrialStep),
        stop: &dyn Fn() -> bool,
    ) -> Result<Tried> {
        // Worked out from the table itself, whose key the copy has too.
        let query = self.ready(&trial.query, RUNS)?;
        // One that can't be run here is one fewer to judge by.
        let others: Vec<Ready> = trial
            .others
            .iter()
            .filter_map(|other| self.ready(other, OTHER_RUNS).ok())
            .collect();
        let rows = self.copied(&trial.table)?;
        let table = &*trial.table;
        let (before, _) = self.timed(&query, None, table, stop, &mut |n| {
            say(TrialStep::Before(n));
        })?;
        let others_before = self.timed_others(&others)?;
        say(TrialStep::Building {
            before_ms: median(&before),
        });
        let made = index_name(table, &trial.index.columns);
        let create = format!(
            "CREATE INDEX {} ON {}",
            name(&made),
            index_on(table, &trial.index.columns)
        );
        let started = Instant::now();
        self.person.each(&create, Some(BUILD), &mut |_, _| Ok(()))?;
        let built_ms = started.elapsed().as_secs_f64() * 1_000.0;
        say(TrialStep::Built { took_ms: built_ms });
        self.person
            .rows(&format!("ANALYZE TABLE {}", whole_table(MAIN, table)))?;
        let (after, used) = self.timed(&query, Some(&made), table, stop, &mut |n| {
            say(TrialStep::After(n));
        })?;
        say(TrialStep::Others {
            after_ms: median(&after),
        });
        let others_after = self.timed_others(&others)?;
        Ok(Tried {
            before,
            after,
            used,
            built_ms,
            // The server doesn't say how large one of a copy is.
            bytes: trial.index.bytes,
            rows,
            others: others_before.into_iter().zip(others_after).collect(),
        })
    }

    /// Stands a copy of `table` in its place, for this session alone; how
    /// many rows it has.
    fn copied(&self, table: &str) -> Result<u64> {
        let large = self.side.rows(&format!(
            "SELECT TABLE_ROWS FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {}",
            literal(table)
        ))?;
        if number(&large).is_some_and(|rows| rows > MOST) {
            return Err(CantTry::TooLarge(table.into()).into());
        }
        // A column worked out from others takes no value.
        let columns = self.side.rows(&format!(
            "SELECT COLUMN_NAME FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {} \
             AND COALESCE(GENERATION_EXPRESSION, '') = '' ORDER BY ORDINAL_POSITION",
            literal(table)
        ))?;
        let columns: Vec<String> = columns
            .iter()
            .filter_map(|row| row.first()?.as_deref().map(name))
            .collect();
        let (copy, whole, columns) = (name(COPY), whole_table(MAIN, table), columns.join(", "));
        self.person
            .run(&format!("CREATE TEMPORARY TABLE {copy} LIKE {whole}"))?;
        let fill = format!("INSERT INTO {copy} ({columns}) SELECT {columns} FROM {whole}");
        let rows = self
            .person
            .each(&fill, Some(BUILD), &mut |_, _| Ok(()))?
            .rows;
        self.person
            .run(&format!("ALTER TABLE {copy} RENAME TO {whole}"))?;
        self.person.rows(&format!("ANALYZE TABLE {whole}"))?;
        Ok(rows)
    }

    /// Runs `query` up to [`RUNS`] times, and says how long each took and
    /// how many of them used the index `made`.
    fn timed(
        &self,
        query: &Ready,
        made: Option<&str>,
        table: &str,
        stop: &dyn Fn() -> bool,
        ran: &mut dyn FnMut(usize),
    ) -> Result<(Vec<f64>, usize)> {
        let started = Instant::now();
        let mut runs = Vec::with_capacity(RUNS);
        let mut used = 0;
        for at in 0..RUNS {
            if at >= ENOUGH && started.elapsed() > LONG_ENOUGH {
                break;
            }
            if stop() {
                return Err(refused("stopped"));
            }
            if let Some(made) = made {
                let plan = listed_plan(&self.person, query.run(at))?;
                let is_made = |key: &str| key.split(',').any(|key| key == made);
                used += usize::from(plan.iter().any(|s| s.key.as_deref().is_some_and(is_made)));
            }
            runs.push(self.run_once(query.run(at)).map_err(|error| {
                // "Can't reopen table"
                if error.code() == Some(1137) {
                    CantTry::ReadTwice(table.into()).into()
                } else {
                    error
                }
            })?);
            ran(at + 1);
        }
        Ok((runs, used))
    }

    fn timed_others(&self, others: &[Ready]) -> Result<Vec<f64>> {
        others
            .iter()
            .map(|other| {
                let runs = (0..OTHER_RUNS).map(|at| match self.run_once(other.run(at)) {
                    // One that reads the copy twice says nothing.
                    Err(error) if !error.lost() => Ok(0.0),
                    ran => ran,
                });
                Ok(median(&runs.collect::<Result<Vec<_>>>()?))
            })
            .collect()
    }

    /// Runs a query to its end, read-only, and says how long it took.
    fn run_once(&self, sql: &str) -> Result<f64> {
        self.person.run("START TRANSACTION READ ONLY")?;
        let started = Instant::now();
        let ran = self.person.each(sql, Some(RUN), &mut |_, _| Ok(()));
        let took = started.elapsed().as_secs_f64() * 1_000.0;
        self.person.run("ROLLBACK")?;
        ran.map(|_| took)
    }

    /// `query` with values for each of `runs`. One that writes, or acts
    /// on the server, isn't run.
    fn ready(&self, query: &Query, runs: usize) -> Result<Ready> {
        let sql = body(&query.sql);
        if !is_query(sql) {
            return Err(CantTry::Writes.into());
        }
        if let Some(function) = acts(&self.side, &self.database, sql)? {
            return Err(CantTry::Acts(function.into()).into());
        }
        let values = self.values(query)?;
        let run = |at: usize| {
            filled(sql, |n| {
                let own = values.get(&n)?;
                own.get(at.checked_rem(own.len())?).map(|value| &**value)
            })
        };
        Ok(Ready((0..runs).map(run).collect()))
    }

    /// Values for each of a statement's parameters, from what its columns
    /// hold.
    fn values(&self, query: &Query) -> Result<BTreeMap<u32, Vec<Box<str>>>> {
        let mut values: BTreeMap<u32, Vec<Box<str>>> = BTreeMap::new();
        // Values that follow from another nobody has said yet.
        let mut later = Vec::new();
        for scan in &query.scans {
            let bounds = || scan.equals.iter().chain(&scan.ranges);
            let columns: Vec<&str> = bounds()
                .filter(|bound| bound.parameter.is_some())
                .map(|bound| &*bound.column)
                .collect();
            let samples = self.sampled(&scan.table, &columns)?;
            for bound in bounds() {
                if let Some(number) = bound.parameter {
                    let held = values_of(bound, &scan.table, &samples);
                    values.entry(number).or_insert(held);
                }
            }
            for hidden in &scan.hidden {
                let Some(number) = hidden.parameter else {
                    continue;
                };
                let given = |n| query.given.iter().find(|(m, _)| *m == n).map(|(_, v)| &**v);
                let is_known = parameters(&hidden.expression).all(|n| given(n).is_some());
                if is_known {
                    let expression = filled(&hidden.expression, given);
                    let held = self.worked_out(&scan.table, &expression)?;
                    values.entry(number).or_insert(held);
                } else {
                    later.push(number);
                }
            }
        }
        for (number, count) in pages(&query.sql) {
            values.insert(number, vec![count.into()]);
        }
        // What a person said it stands for is what it stands for.
        for (number, value) in &query.given {
            values.insert(*number, vec![value.clone()]);
        }
        let missing: Vec<u32> = (1..=count(&query.sql))
            .filter(|n| values.get(n).is_none_or(Vec::is_empty))
            .collect();
        if missing.is_empty() {
            return Ok(values);
        }
        let (waiting, first): (Vec<u32>, Vec<u32>) =
            missing.into_iter().partition(|n| later.contains(n));
        // Each waiting for another: all of them, then.
        let asked = if first.is_empty() { waiting } else { first };
        Err(CantTry::NoValues(asked.into()).into())
    }

    fn sampled(&self, table: &str, columns: &[&str]) -> Result<Samples> {
        if columns.is_empty() {
            return Ok(Samples::new());
        }
        let want = crate::wants::Want {
            table: table.into(),
            equals: columns
                .iter()
                .map(|column| sequelizer_engine::optimise::Bound {
                    column: (*column).into(),
                    parameter: None,
                    side: sequelizer_engine::optimise::Side::Equal,
                })
                .collect(),
            ..crate::wants::Want::default()
        };
        self.samples(&[], std::iter::once(&want))
    }

    /// What a query's own expression over a column comes to, in some of
    /// the rows there are.
    fn worked_out(&self, table: &str, expression: &str) -> Result<Vec<Box<str>>> {
        let rows = self.side.rows(&format!(
            "SELECT DISTINCT {expression} FROM (SELECT * FROM {} LIMIT 5000) AS s LIMIT {RUNS}",
            whole_table(MAIN, table)
        ))?;
        Ok(rows
            .into_iter()
            .filter_map(|row| row.into_iter().next()?)
            .filter(|value| value.len() <= LONG)
            .collect())
    }

    /// `query` beside `rewritten`, which takes the same parameters in the
    /// same places, for up to six different sets of values the tables
    /// hold. For a connection of its own.
    pub fn compare_rewrite(&self, query: &Query, rewritten: &str) -> Result<Vec<Comparison>> {
        let (sql, other) = (body(&query.sql), body(rewritten));
        // A model may have written the second.
        brings_nothing(&self.side, &self.database, sql, other)?;
        let values = self.values(query)?;
        let of = |at: usize| {
            let values = &values;
            move |n: u32| {
                let own: &Vec<Box<str>> = values.get(&n)?;
                own.get(at.checked_rem(own.len())?).map(|value| &**value)
            }
        };
        let mut tried: Vec<String> = Vec::new();
        let mut compared = Vec::new();
        for at in 0..RUNS {
            let first = filled(sql, of(at));
            if tried.len() == TIMES || tried.contains(&first) {
                continue;
            }
            let (rows, sum, before_ms) = self.weigh(&first)?;
            let (now_rows, now_sum, now_ms) = self.weigh(&filled(other, of(at)))?;
            let said: Vec<&str> = (1..=count(sql)).filter_map(of(at)).collect();
            compared.push(Comparison {
                values: said.join(", ").into(),
                rows,
                before_ms,
                now_ms,
                same: if (rows, sum) == (now_rows, now_sum) {
                    Same::Yes
                } else {
                    Same::No { rows: now_rows }
                },
            });
            tried.push(first);
        }
        Ok(compared)
    }

    /// How many rows `sql` returns, a number that is the same only for
    /// the same rows in any order, and how long it took.
    fn weigh(&self, sql: &str) -> Result<(u64, u64, f64)> {
        self.person.run("START TRANSACTION READ ONLY")?;
        let started = Instant::now();
        let (mut rows, mut sum, mut spare) = (0, 0_u64, String::new());
        let ran = self.person.each(sql, Some(RUN), &mut |said, row| {
            let mut hasher = DefaultHasher::new();
            texts(said, row, &mut spare)?.hash(&mut hasher);
            rows += 1;
            sum = sum.wrapping_add(hasher.finish());
            Ok(())
        });
        let took = started.elapsed().as_secs_f64() * 1_000.0;
        self.person.run("ROLLBACK")?;
        ran.map_err(|error: Error| error.in_statement(sql))?;
        Ok((rows, sum, took))
    }
}
