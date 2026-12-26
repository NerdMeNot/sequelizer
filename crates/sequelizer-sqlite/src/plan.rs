//! `SQLite`'s plans, told as steps. It says how it reads each table and
//! nothing of what that costs, so no figure is shown but how long the
//! whole took, where it ran.

use std::collections::HashMap;
use std::time::Instant;

use sequelizer_engine::plan::{Actual, Explain, Plain, Plan, PlanKind, Step};

use crate::catalog::{number, text};
use crate::error::refused;
use crate::rows::read_text;
use crate::source::Row;
use crate::sql::body;
use crate::table::index_in;
use crate::{Result, Sqlite};

/// Goes before a statement to have its plan.
pub const EXPLAIN: &str = "EXPLAIN QUERY PLAN ";

impl Sqlite {
    /// How a statement would run, or with `Explain::Run` how long it took.
    /// A change that is timed is rolled back, unless the person has a
    /// transaction of their own open: then it is refused, not run in it.
    pub fn explain(&self, sql: &str, how: Explain) -> Result<Plan> {
        let writes = !self.source.person.prepare(sql)?.readonly();
        let steps = steps(&self.source.person, sql)?;
        if how == Explain::Plan {
            return Ok(plan_of(&steps, writes, None));
        }
        let own = !self.transaction().is_open();
        if writes && !own {
            // Undone with theirs, or kept with it, neither of which they
            // asked for.
            return Err(refused(
                "Timing a change rolls it back, which would end your transaction. \
                 Commit or roll back first.",
            ));
        }
        if own {
            self.source.person.execute_batch("BEGIN")?;
        }
        let ran = run(&self.source.person, sql);
        if own {
            self.roll_back();
        }
        Ok(plan_of(&steps, writes, Some(ran?)))
    }
}

pub(crate) fn steps(connection: &rusqlite::Connection, sql: &str) -> Result<Vec<Row>> {
    read_text(connection, &format!("{EXPLAIN}{}", body(sql)), None)
        .map_err(|error| error.after(EXPLAIN.len()))
}

/// Runs it to its end; how many rows it gave or changed, and how long it
/// took in milliseconds.
pub(crate) fn run(connection: &rusqlite::Connection, sql: &str) -> Result<(u32, f64)> {
    let started = Instant::now();
    let mut statement = connection.prepare(sql)?;
    let has_rows = statement.column_count() > 0;
    let mut rows = statement.raw_query();
    let mut given = 0_u32;
    while let Some(row) = rows.next()? {
        // Worked out, as it would be to show it.
        row.get_ref(0)?;
        given = given.saturating_add(1);
    }
    drop(rows);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let changed = u32::try_from(connection.changes()).unwrap_or(u32::MAX);
    Ok((if has_rows { given } else { changed }, ms))
}

/// The plan whose steps are `rows`, as `EXPLAIN QUERY PLAN` gives them;
/// `ran` is the rows it gave or changed and how long it took.
#[must_use]
pub fn plan_of(rows: &[Row], writes: bool, ran: Option<(u32, f64)>) -> Plan {
    let top = Step {
        depth: 0,
        plain: if writes {
            said("Change the rows", "changing the rows", None)
        } else {
            said("Give the rows", "giving the rows", None)
        },
        operation: "statement".into(),
        target: None,
        details: Vec::new(),
        cost: 0.0,
        estimated_rows: 0.0,
        actual: ran.map(|(rows, ms)| Actual {
            rows: Some(rows.into()),
            loops: 1.0,
            total_ms: ms,
            processes: 1.0,
        }),
        buffers: None,
    };
    let mut depths: HashMap<i64, usize> = HashMap::new();
    let steps = rows.iter().map(|row| {
        let id = number(row, 0).unwrap_or(0);
        let parent: i64 = number(row, 1).unwrap_or(0);
        let depth = depths.get(&parent).copied().unwrap_or(0) + 1;
        depths.insert(id, depth);
        let words = text(row, 3);
        let (operation, target) = words.split_once(' ').unwrap_or((words, ""));
        Step {
            depth,
            plain: plain(words),
            operation: operation.to_ascii_lowercase().into(),
            target: (!target.is_empty()).then(|| target.into()),
            details: Vec::new(),
            cost: 0.0,
            estimated_rows: 0.0,
            actual: None,
            buffers: None,
        }
    });
    Plan {
        kind: if ran.is_some() {
            PlanKind::Analyzed
        } else {
            PlanKind::Estimated
        },
        steps: std::iter::once(top).chain(steps).collect(),
        planning_ms: None,
        execution_ms: ran.map(|(_, ms)| ms),
        writes,
    }
}

fn said(does: &str, doing: &str, how: Option<String>) -> Plain {
    Plain {
        does: does.into(),
        doing: doing.into(),
        how: how.map(Into::into),
    }
}

/// What the brackets at the end of a step hold: `(status=? AND id>?)`.
fn tested(words: &str) -> Option<String> {
    let (_, inside) = words.rsplit_once('(')?;
    let columns: Vec<&str> = inside
        .trim_end_matches(')')
        .split(" AND ")
        .map(|test| test.split(['=', '<', '>']).next().unwrap_or(test))
        .collect();
    Some(columns.join(" and "))
}

/// A step in plain words.
fn plain(words: &str) -> Plain {
    let after = |start: &str| words.strip_prefix(start);
    let of = |rest: &str| rest.split(" USING ").next().unwrap_or(rest).to_owned();
    if let Some(rest) = after("SEARCH ") {
        let table = of(rest);
        let by = tested(rest).unwrap_or_default();
        let how = match index_in(words) {
            Some(index) => format!("by {by}, found in {index}"),
            None if rest.contains("AUTOMATIC") => {
                format!("by {by}, in an index made for this query alone")
            }
            None => format!("by its key, {by}"),
        };
        return said(
            &format!("Look up {table}"),
            &format!("looking up {table}"),
            Some(how),
        );
    }
    if words == "SCAN CONSTANT ROW" {
        return said("Work out one row", "working out one row", None);
    }
    if let Some(rest) = after("SCAN ") {
        let table = of(rest);
        let how = index_in(words).map_or_else(
            || "every row".to_owned(),
            |index| format!("every row, in the order of {index}"),
        );
        return said(
            &format!("Read {table}"),
            &format!("reading every row of {table}"),
            Some(how),
        );
    }
    if let Some(rest) = after("USE TEMP B-TREE FOR ") {
        let (does, doing) = match rest {
            "GROUP BY" => ("Sort to group", "sorting the rows to group them"),
            rest if rest.contains("DISTINCT") => ("Drop repeats", "dropping repeated rows"),
            rest if rest.contains("ORDER BY") => ("Sort", "sorting the rows"),
            _ => ("Keep rows aside", "keeping rows aside"),
        };
        return said(does, doing, None);
    }
    if let Some(rest) = after("MATERIALIZE ").or_else(|| after("CO-ROUTINE ")) {
        return said(
            &format!("Work out {rest}"),
            &format!("working out {rest}"),
            None,
        );
    }
    if words.contains("SUBQUERY") {
        let how = words
            .starts_with("CORRELATED")
            .then(|| "once for every row".to_owned());
        return said("Work out a subquery", "working out a subquery", how);
    }
    let mut lower = words.to_ascii_lowercase();
    let doing = lower.clone();
    if let Some(first) = lower.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    said(&lower, &doing, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_said_in_plain_words() {
        let of = |words| {
            let plain = plain(words);
            (
                plain.does.to_string(),
                plain.how.as_deref().unwrap_or_default().to_owned(),
            )
        };
        let told = |does: &str, how: &str| (does.to_owned(), how.to_owned());
        assert_eq!(of("SCAN orders"), told("Read orders", "every row"));
        assert_eq!(
            of("SEARCH o USING COVERING INDEX by_day (status=? AND at>?)"),
            told("Look up o", "by status and at, found in by_day")
        );
        assert_eq!(
            of("SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"),
            told("Look up c", "by its key, rowid")
        );
        assert_eq!(of("USE TEMP B-TREE FOR ORDER BY"), told("Sort", ""));
        assert_eq!(
            of("CORRELATED SCALAR SUBQUERY 1"),
            told("Work out a subquery", "once for every row")
        );
        assert_eq!(of("LEFT-MOST SUBQUERY"), told("Work out a subquery", ""));
        assert_eq!(of("COMPOUND QUERY"), told("Compound query", ""));
    }
}
