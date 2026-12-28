//! Tries an index on a server where nothing depends on it: the query is
//! timed with values the tables hold, the index is built, the query is
//! timed again, and everything is rolled back. The runs are read-only;
//! only the index is written, and it never outlives the transaction. Its
//! lock keeps writes to that one table waiting until then.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sequelizer_engine::optimise::{Bound, Query, Side, Trial, TrialStep, Tried};
use tokio_postgres::types::Type;

use super::{CantTry, index_name, index_on, on};
use crate::ai::server_action;
use crate::ddl::name;
use crate::explain::scans::{self, Looked};
use crate::quote::{quote_ident, quote_literal};
use crate::table::unsigned;
use crate::{Error, Result, Server};

/// How often a query is run, and the runs that are enough once it has
/// taken long.
const RUNS: usize = 20;
const ENOUGH: usize = 3;
const LONG: Duration = Duration::from_secs(10);
/// The other queries are run this often each.
const OTHER_RUNS: usize = 3;

const LIMITS: &str = "BEGIN; SET LOCAL lock_timeout = '3s'; \
     SET LOCAL statement_timeout = '120s'; SET LOCAL plan_cache_mode = force_custom_plan";
/// The runs can change nothing, and what they set is undone with them.
const READING: &str = "SAVEPOINT sequelizer_runs; SET LOCAL transaction_read_only = on; \
     SET LOCAL statement_timeout = '30s'";
const READ: &str = "ROLLBACK TO SAVEPOINT sequelizer_runs; RELEASE SAVEPOINT sequelizer_runs";

/// A column's commonest values, then a hundred spread over all of them,
/// as the server's statistics have them.
const VALUES: &str = "SELECT s.most_common_vals::text::text[], s.histogram_bounds::text::text[]
     FROM pg_catalog.pg_stats s
     WHERE s.schemaname = $1 AND s.tablename = $2 AND s.attname = $3 AND NOT s.inherited";

/// Whether the index can be used by the transaction that made it.
const WAITS: &str = "SELECT i.indcheckxmin, pg_catalog.pg_relation_size(i.indexrelid),
        t.reltuples::int8
     FROM pg_catalog.pg_index i
     JOIN pg_catalog.pg_class t ON t.oid = i.indrelid
     JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = $1 AND c.relname = $2";

/// A query prepared for running, and the values for each run.
struct Ready {
    prepared: String,
    values: Vec<String>,
}

impl Ready {
    fn run(&self, at: usize) -> String {
        let given = self
            .values
            .get(at % self.values.len().max(1))
            .map_or("", String::as_str);
        format!("EXECUTE {}{given}", self.prepared)
    }
}

impl Server {
    /// Tries `trial`, saying how far it has got as it goes. Whatever
    /// happens, the server ends as it was: the transaction is rolled back,
    /// by it or, if this session is lost, by the server.
    pub async fn try_index(&self, trial: &Trial, say: impl Fn(TrialStep) + Sync) -> Result<Tried> {
        self.client.batch_execute(LIMITS).await?;
        let tried = self.tried(trial, &say).await;
        say(TrialStep::Undoing);
        let undone = self.client.batch_execute("ROLLBACK; DEALLOCATE ALL").await;
        let tried = tried?;
        undone?;
        Ok(tried)
    }

    /// Ends a trial left half way: nothing of it stays. What it was running
    /// is stopped first: an index half made keeps the table's writes
    /// waiting.
    pub async fn undo_trial(&self) {
        // Unheard, it runs to its end or its time limit, and is undone then.
        self.canceller().cancel().await.ok();
        for _ in 0..2 {
            // The cancel may stop the first of these instead, so there is a
            // second. Both failing means the session is gone, and the
            // server has undone it.
            let undone = self.client.batch_execute("ROLLBACK; DEALLOCATE ALL").await;
            if undone.is_ok() {
                break;
            }
        }
    }

    async fn tried(&self, trial: &Trial, say: &(impl Fn(TrialStep) + Sync)) -> Result<Tried> {
        let query = self.ready(&trial.query, "sequelizer_try").await?;
        let mut others = Vec::new();
        for (at, other) in trial.others.iter().enumerate() {
            // One that can't be run here is one fewer to judge by.
            let ready = self.ready(other, &format!("sequelizer_try_{at}")).await;
            others.extend(ready.ok());
        }
        self.client.batch_execute(READING).await?;
        let (before, _) = self
            .timed(&query, |n| say(TrialStep::Before(n)), None)
            .await?;
        let others_before = self.timed_others(&others).await?;
        self.client.batch_execute(READ).await?;

        let before_ms = sequelizer_engine::optimise::median(&before);
        say(TrialStep::Building { before_ms });
        let made = index_name(&trial.table, &trial.index.columns);
        let create = format!(
            "CREATE INDEX {} ON {}",
            name(&made),
            index_on(&trial.schema, &trial.table, &trial.index.columns)
        );
        let started = Instant::now();
        self.client.batch_execute(&create).await?;
        let built_ms = started.elapsed().as_secs_f64() * 1_000.;
        let row = self
            .client
            .query_typed(WAITS, &[(&&*trial.schema, Type::TEXT), (&made, Type::TEXT)])
            .await?;
        let row = row
            .first()
            .ok_or_else(|| Error::Unexpected("an index that isn\u{2019}t there".into()))?;
        if row.try_get(0)? {
            return Err(CantTry::TooFresh(trial.table.clone()).into()); // the message owns it
        }
        let bytes = unsigned(row.try_get(1)?).unwrap_or(0);
        let rows = unsigned(row.try_get(2)?).unwrap_or(0);
        say(TrialStep::Built { took_ms: built_ms });

        self.client.batch_execute(READING).await?;
        let (after, used) = self
            .timed(&query, |n| say(TrialStep::After(n)), Some(&made))
            .await?;
        let after_ms = sequelizer_engine::optimise::median(&after);
        say(TrialStep::Others { after_ms });
        let others_after = self.timed_others(&others).await?;
        self.client.batch_execute(READ).await?;
        Ok(Tried {
            before,
            after,
            used,
            built_ms,
            bytes,
            rows,
            others: others_before.into_iter().zip(others_after).collect(),
        })
    }

    /// Runs `query` up to [`RUNS`] times, and says how long each took and
    /// how many of them used the index `made`.
    async fn timed(
        &self,
        query: &Ready,
        ran: impl Fn(usize),
        made: Option<&str>,
    ) -> Result<(Vec<f64>, usize)> {
        let started = Instant::now();
        let mut runs = Vec::with_capacity(RUNS);
        let mut used = 0;
        for at in 0..RUNS {
            if at >= ENOUGH && started.elapsed() > LONG {
                break;
            }
            let read = self.run_once(&query.run(at)).await?;
            runs.push(read.execution_ms.unwrap_or(0.));
            used += usize::from(made.is_some_and(|m| read.indexes.iter().any(|i| **i == *m)));
            ran(at + 1);
        }
        Ok((runs, used))
    }

    async fn timed_others(&self, others: &[Ready]) -> Result<Vec<f64>> {
        let mut times = Vec::with_capacity(others.len());
        for other in others {
            let mut runs = Vec::with_capacity(OTHER_RUNS);
            for at in 0..OTHER_RUNS {
                let read = self.run_once(&other.run(at)).await?;
                runs.push(read.execution_ms.unwrap_or(0.));
            }
            times.push(sequelizer_engine::optimise::median(&runs));
        }
        Ok(times)
    }

    async fn run_once(&self, execute: &str) -> Result<Looked> {
        let explain = format!("EXPLAIN (ANALYZE, TIMING OFF, VERBOSE, FORMAT JSON) {execute}");
        scans::read(&self.document(&explain).await?, |_, _, _| false)
    }

    /// Prepares `query` under `prepared` with values to run it with. One
    /// that writes, or acts on the server, isn't run. A failure is undone,
    /// so the transaction goes on.
    async fn ready(&self, query: &Query, prepared: &str) -> Result<Ready> {
        self.client
            .batch_execute("SAVEPOINT sequelizer_ready")
            .await?;
        let ready = self.prepared_with_values(query, prepared).await;
        if ready.is_err() {
            self.client
                .batch_execute("ROLLBACK TO SAVEPOINT sequelizer_ready")
                .await?;
        }
        ready
    }

    async fn prepared_with_values(&self, query: &Query, prepared: &str) -> Result<Ready> {
        let sql = query.sql.trim().trim_end_matches(';');
        self.client
            .execute_typed(&format!("PREPARE {prepared} AS {sql}"), &[])
            .await?;
        let types = self.parameter_types(prepared).await?;
        let values = self.values(query, &types).await?;
        let ready = Ready {
            prepared: prepared.to_owned(),
            values,
        };
        let plan = self
            .document(&format!("EXPLAIN (VERBOSE, FORMAT JSON) {}", ready.run(0)))
            .await?;
        if let Some(function) = server_action(&plan) {
            return Err(CantTry::Acts(function.into()).into());
        }
        // The runs are read-only, so a write would fail halfway.
        let writes = scans::read(&plan, |_, _, _| false)?.writes;
        if writes {
            return Err(CantTry::Writes.into());
        }
        Ok(ready)
    }

    /// `('41', '2026-12-01')` for each of up to [`RUNS`] runs, from what
    /// the statistics say the columns hold.
    pub(super) async fn values(&self, query: &Query, types: &[String]) -> Result<Vec<String>> {
        if types.is_empty() {
            return Ok(vec![String::new()]);
        }
        let mut columns: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        // Values that follow from another nobody has said yet.
        let mut later = Vec::new();
        for scan in &query.scans {
            let (schema, table) = (&*scan.schema, &*scan.table);
            for bound in scan.equals.iter().chain(&scan.ranges) {
                if let Some(at) = place(bound.parameter) {
                    let values = self.held_values(schema, table, bound).await?;
                    columns.entry(at).or_insert(values);
                }
            }
            for hidden in &scan.hidden {
                let Some(at) = place(hidden.parameter) else {
                    continue;
                };
                if let Some(expression) = filled(&hidden.expression, &query.given) {
                    let values = self.expression_values(schema, table, &expression).await?;
                    columns.entry(at).or_insert(values);
                } else {
                    later.push(at);
                }
            }
        }
        for (at, held) in types.iter().enumerate() {
            let number = format!("${}", at + 1);
            if let Some(count) = paged(&query.sql, &number)
                && matches!(held.as_str(), "bigint" | "integer")
            {
                columns.insert(at, vec![count.to_owned()]);
            }
        }
        // What a person said it stands for is what it stands for.
        for (number, value) in &query.given {
            if let Some(at) = place(Some(*number)) {
                columns.insert(at, vec![value.to_string()]);
            }
        }
        let missing: Vec<(u32, usize)> = (1..)
            .zip(0..types.len())
            .filter(|(_, at)| columns.get(at).is_none_or(Vec::is_empty))
            .collect();
        if !missing.is_empty() {
            let first = missing.iter().filter(|(_, at)| !later.contains(at));
            let first: Vec<u32> = first.map(|(number, _)| *number).collect();
            // Each waiting for another: all of them, then.
            let missing = if first.is_empty() {
                missing.into_iter().map(|(number, _)| number).collect()
            } else {
                first
            };
            return Err(CantTry::NoValues(missing.into()).into());
        }
        let each: Vec<&Vec<String>> = columns.values().collect();
        let runs = (0..RUNS).map(|run| {
            let given: Vec<String> = each
                .iter()
                .filter_map(|values| values.get(run % values.len()))
                .map(|value| quote_literal(value))
                .collect();
            format!("({})", given.join(", "))
        });
        Ok(runs.collect())
    }

    /// Values of a column to hold it against, as its statistics have
    /// them: the commonest for one value, and both ends of a tenth of the
    /// rows for a range.
    async fn held_values(&self, schema: &str, table: &str, bound: &Bound) -> Result<Vec<String>> {
        let column = &*bound.column;
        let rows = self
            .client
            .query_typed(
                VALUES,
                &[
                    (&schema, Type::TEXT),
                    (&table, Type::TEXT),
                    (&column, Type::TEXT),
                ],
            )
            .await?;
        let read = |at: usize| -> Result<Vec<String>> {
            let found = rows.first().map(|row| row.try_get::<_, Option<Vec<_>>>(at));
            Ok(found.transpose()?.flatten().unwrap_or_default())
        };
        let (common, spread) = (read(0)?, read(1)?);
        let values = match bound.side {
            Side::Equal if !common.is_empty() => common,
            Side::Equal => spread,
            side => part(&spread, side),
        };
        if !values.is_empty() {
            return Ok(values);
        }
        // Not analysed yet, or not told to this login: a few as they come.
        let few = format!(
            "SELECT v::text FROM (SELECT {} AS v FROM {} LIMIT {RUNS}) f WHERE v IS NOT NULL",
            quote_ident(column),
            on(schema, table)
        );
        self.texts(&few).await
    }

    /// What a query's own expression over a column comes to, in the rows
    /// there are.
    async fn expression_values(
        &self,
        schema: &str,
        table: &str,
        expression: &str,
    ) -> Result<Vec<String>> {
        let some = format!(
            "SELECT DISTINCT v::text FROM (SELECT {expression} AS v FROM {}
                TABLESAMPLE SYSTEM (5) LIMIT 5000) s WHERE v IS NOT NULL
             ORDER BY 1 DESC LIMIT {RUNS}",
            on(schema, table)
        );
        let found = self.texts(&some).await?;
        if !found.is_empty() {
            return Ok(found);
        }
        // A small table can be sampled to nothing.
        self.texts(&some.replace("TABLESAMPLE SYSTEM (5)", ""))
            .await
    }

    async fn texts(&self, sql: &str) -> Result<Vec<String>> {
        let rows = self.client.query_typed(sql, &[]).await?;
        rows.iter().map(|row| Ok(row.try_get(0)?)).collect()
    }
}

/// `$3`'s place among the values.
fn place(parameter: Option<u32>) -> Option<usize> {
    usize::try_from(parameter?).ok()?.checked_sub(1)
}

/// `expression` with what a person said its parameters stand for; `None`
/// while one of them isn't known.
fn filled(expression: &str, given: &[(u32, Box<str>)]) -> Option<String> {
    let mut parts = expression.split('$');
    let mut whole = parts.next()?.to_owned();
    for part in parts {
        let end = part.find(|c: char| !c.is_ascii_digit());
        let (number, rest) = part.split_at(end.unwrap_or(part.len()));
        let number: u32 = number.parse().ok()?;
        let (_, value) = given.iter().find(|(n, _)| *n == number)?;
        whole.push_str(&quote_literal(value));
        whole.push_str(rest);
    }
    Some(whole)
}

/// One end of ranges a tenth of the values long, out of `spread`, which
/// is sorted.
fn part(spread: &[String], side: Side) -> Vec<String> {
    let tenth = spread.len() / 10;
    let starts = spread.len() - tenth;
    (0..RUNS)
        .filter_map(|run| {
            let from = (run * 7).checked_rem(starts)?;
            let at = if side == Side::From {
                from
            } else {
                from + tenth
            };
            // Copied: the statistics are let go of.
            spread.get(at.min(spread.len() - 1)).cloned()
        })
        .collect()
}

/// What to give a parameter that says how many rows to return or skip.
fn paged(sql: &str, parameter: &str) -> Option<&'static str> {
    let words: Vec<&str> = sql.split_whitespace().collect();
    words.windows(2).find_map(|pair| {
        let [before, after] = pair else {
            return None;
        };
        if after.trim_end_matches([')', ';', ',']) != parameter {
            None
        } else if before.eq_ignore_ascii_case("limit") {
            Some("50")
        } else if before.eq_ignore_ascii_case("offset") {
            Some("0")
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expression_takes_what_a_person_said() {
        let month = "to_char(placed_at, $12)";
        let given = [(12, "YYYY-MM".into()), (1, "it's".into())];
        assert_eq!(
            filled(month, &given).unwrap(),
            "to_char(placed_at, 'YYYY-MM')"
        );
        assert_eq!(filled("lower($1)", &given).unwrap(), "lower('it''s')");
        assert_eq!(filled("lower(email)", &[]).unwrap(), "lower(email)");
        assert_eq!(filled(month, &given[1..]), None);
        assert_eq!(filled("a || '$'", &given), None, "not one of its own");
    }

    #[test]
    fn a_page_size_is_told_from_other_numbers() {
        let sql = "SELECT * FROM t WHERE a = $1 LIMIT $2 OFFSET $3";
        assert_eq!(paged(sql, "$1"), None);
        assert_eq!(paged(sql, "$2"), Some("50"));
        assert_eq!(paged(sql, "$3"), Some("0"));
        assert_eq!(paged("(SELECT 1 limit $12)", "$1"), None);
        assert_eq!(paged("(SELECT 1 limit $12)", "$12"), Some("50"));
    }

    #[test]
    fn a_range_starts_before_it_ends() {
        let spread: Vec<String> = (0..101).map(|n| format!("{n:03}")).collect();
        let (from, to) = (part(&spread, Side::From), part(&spread, Side::To));
        assert_eq!(from.len(), RUNS);
        assert!(from.iter().zip(&to).all(|(from, to)| from < to));
        assert_eq!(part(&[], Side::From), Vec::<String>::new());
        assert_eq!(part(&["x".to_owned()], Side::To).len(), RUNS);
        assert_eq!(place(Some(0)), None);
        assert_eq!(place(Some(2)), Some(1));
    }
}
