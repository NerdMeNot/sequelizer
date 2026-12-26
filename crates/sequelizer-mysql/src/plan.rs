//! Plans told as steps. `MySQL` writes one as a tree of words, with what
//! each step costs and, once run, took; `MariaDB` as JSON, a table at a
//! time. A change to rows `MySQL` can't write as a tree is told from its
//! plain list instead.

use std::time::{Duration, Instant};

use sequelizer_engine::Engine;
use sequelizer_engine::json::{self, Value};
use sequelizer_engine::plan::{Actual, Explain, Plain, Plan, PlanKind, Step};

use crate::line::{Line, Row, texts};
use crate::lists::text;
use crate::sql::{body, first_word, is_query};
use crate::{MySql, Result, refused};

impl MySql {
    /// How a statement would run, or with `Explain::Run` how it did. A
    /// change that is timed is rolled back, unless the person has a
    /// transaction of their own open: then it is refused, not run in it.
    pub fn explain(&self, sql: &str, how: Explain) -> Result<Plan> {
        let writes = !is_query(sql);
        if how == Explain::Plan {
            return planned(&self.person, self.engine, sql).map_err(|e| e.in_statement(sql));
        }
        if !writes {
            return timed(&self.person, self.engine, sql, None).map_err(|e| e.in_statement(sql));
        }
        if self.person.is_open() {
            return Err(refused(
                "Timing a change rolls it back, which would end your transaction. \
                 Commit or roll back first.",
            ));
        }
        self.may_undo(sql)?;
        // Before it runs: what it changes may change its plan.
        let plan = planned(&self.person, self.engine, sql).map_err(|e| e.in_statement(sql))?;
        self.person.run("START TRANSACTION")?;
        let started = Instant::now();
        let ran = self.person.run(body(sql));
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        self.person.run("ROLLBACK")?;
        let rows = ran.map_err(|error| error.in_statement(sql))?.rows;
        Ok(ran_in(plan, rows, ms))
    }

    /// An error where a statement couldn't be taken back: it isn't one
    /// that changes rows, or its table keeps them at once.
    pub(crate) fn may_undo(&self, sql: &str) -> Result<()> {
        let is_change = matches!(
            &*first_word(sql),
            "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH"
        );
        let table = sequelizer_sql::changed_table(sequelizer_engine::Dialect::MySql, sql);
        let Some(table) = table.filter(|_| is_change) else {
            return Err(refused(
                "Only a query, or a change to rows, can be timed: anything else couldn't be \
                 rolled back",
            ));
        };
        let table = table.rsplit_once('.').map_or(&*table, |(_, table)| table);
        if self.keeps_at_once(table)? {
            return Err(refused(format!(
                "{table} is kept by a storage engine without transactions: a change to it can't \
                 be rolled back, so it isn't tried"
            )));
        }
        Ok(())
    }
}

/// The plan of one statement, which doesn't run.
pub fn planned(line: &Line, engine: Engine, sql: &str) -> Result<Plan> {
    let (sql, writes) = (body(sql), !is_query(sql));
    if engine == Engine::MariaDb {
        let said = line.rows(&format!("EXPLAIN FORMAT=JSON {sql}"))?;
        if let Some(steps) = of_json(first(&said)) {
            return Ok(plan_of(steps, PlanKind::Estimated, writes));
        }
    } else {
        let said = line.rows(&format!("EXPLAIN FORMAT=TREE {sql}"))?;
        let steps = of_tree(first(&said));
        if !steps.is_empty() {
            return Ok(plan_of(steps, PlanKind::Estimated, writes));
        }
    }
    let rows = listed_plan(line, sql)?;
    Ok(plan_of(of_list(&rows), PlanKind::Estimated, writes))
}

/// A statement's plan as the plain list both servers write alike.
pub fn listed_plan(line: &Line, sql: &str) -> Result<Vec<Listed>> {
    let mut rows = Vec::new();
    line.each(
        &format!("EXPLAIN FORMAT=TRADITIONAL {}", body(sql)),
        None,
        &mut |said, row| {
            let row = texts(said, row, &mut String::new())?;
            // By name: the two servers have different ones.
            let of = |called: &str| {
                let at = said
                    .iter()
                    .position(|column| column.name.eq_ignore_ascii_case(called));
                at.and_then(|at| row.get(at)?.clone())
            };
            rows.push(Listed {
                id: of("id").unwrap_or_default(),
                what: of("select_type").unwrap_or_default(),
                table: of("table"),
                way: of("type").unwrap_or_default(),
                key: of("key"),
                rows: of("rows").and_then(|n| n.parse().ok()).unwrap_or(0.0),
                filtered: of("filtered").and_then(|n| n.parse().ok()).unwrap_or(100.0),
                extra: of("Extra").unwrap_or_default(),
            });
            Ok(())
        },
    )?;
    Ok(rows)
}

/// The plan of a query that ran to its end, with what each step took.
pub fn timed(line: &Line, engine: Engine, sql: &str, limit: Option<Duration>) -> Result<Plan> {
    let sql = body(sql);
    let steps = if engine == Engine::MariaDb {
        let said = line.rows_within(&format!("ANALYZE FORMAT=JSON {sql}"), limit)?;
        of_json(first(&said)).unwrap_or_default()
    } else {
        of_tree(first(
            &line.rows_within(&format!("EXPLAIN ANALYZE {sql}"), limit)?,
        ))
    };
    Ok(plan_of(steps, PlanKind::Analyzed, false))
}

fn first(rows: &[Row]) -> &str {
    rows.first().map_or("", |row| text(row, 0))
}

fn plan_of(steps: Vec<Step>, kind: PlanKind, writes: bool) -> Plan {
    let steps = match steps.iter().filter(|step| step.depth == 0).count() {
        0 | 1 => steps,
        // Subqueries stand beside the query they are in.
        _ => {
            let tops = || steps.iter().filter(|step| step.depth == 0);
            let ms = |actual: Actual| actual.total_ms * actual.loops;
            let top = Step {
                cost: tops().map(|step| step.cost).sum(),
                estimated_rows: tops().next().map_or(0.0, |step| step.estimated_rows),
                actual: tops()
                    .next()
                    .and_then(|step| step.actual)
                    .map(|first| Actual {
                        total_ms: tops().filter_map(|step| step.actual).map(ms).sum(),
                        ..first
                    }),
                ..step(
                    0,
                    said("Give the rows", "giving the rows", None),
                    "statement",
                )
            };
            std::iter::once(top)
                .chain(steps.into_iter().map(|step| Step {
                    depth: step.depth + 1,
                    ..step
                }))
                .collect()
        }
    };
    Plan {
        kind,
        planning_ms: None,
        execution_ms: steps
            .first()
            .and_then(|step| step.actual)
            .map(|actual| actual.total_ms),
        steps,
        writes,
    }
}

/// A plan with how many rows its statement changed, and how long it took.
fn ran_in(plan: Plan, rows: u64, ms: f64) -> Plan {
    let rows = f64::from(u32::try_from(rows).unwrap_or(u32::MAX));
    let mut steps = plan.steps;
    if let Some(top) = steps.first_mut() {
        top.actual = Some(Actual {
            rows: Some(rows),
            loops: 1.0,
            total_ms: ms,
            processes: 1.0,
        });
    }
    Plan {
        kind: PlanKind::Analyzed,
        steps,
        execution_ms: Some(ms),
        ..plan
    }
}

fn said(does: &str, doing: &str, how: Option<String>) -> Plain {
    Plain {
        does: does.into(),
        doing: doing.into(),
        how: how.map(Into::into),
    }
}

fn step(depth: usize, plain: Plain, operation: &str) -> Step {
    Step {
        depth,
        plain,
        operation: operation.into(),
        target: None,
        details: Vec::new(),
        cost: 0.0,
        estimated_rows: 0.0,
        actual: None,
        buffers: None,
    }
}

/// `(cost=0.25..1.5 rows=8)` and `(actual time=0.1..2.7 rows=8 loops=1)`:
/// the last of a stretch is what the whole of it took.
fn figure(within: &str, called: &str) -> Option<f64> {
    let (_, rest) = within.split_once(called)?;
    let said = rest.split([' ', ')']).next()?;
    said.rsplit("..").next()?.parse().ok()
}

/// The steps of a tree `MySQL` wrote; none where it couldn't.
fn of_tree(tree: &str) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for line in tree.lines() {
        let Some((before, words)) = line.split_once("-> ") else {
            continue;
        };
        // An arrow in a condition isn't a step's.
        // Nor is saying that there is no tree.
        if !before.bytes().all(|b| b == b' ') || words.starts_with("<not executable") {
            continue;
        }
        let (words, actual) = match words.split_once("  (actual time=") {
            Some((words, actual)) => (words, Some(format!("time={actual}"))),
            None => match words.split_once(" (actual time=") {
                Some((words, actual)) => (words, Some(format!("time={actual}"))),
                None => (words, None),
            },
        };
        let is_never = words.contains("(never executed)");
        let words = words
            .trim_end()
            .trim_end_matches("(never executed)")
            .trim_end();
        let (words, cost) = words
            .rsplit_once("  (cost=")
            .map_or((words, None), |split| {
                (split.0, Some(format!("cost={}", split.1)))
            });
        let of = |within: &Option<String>, called| {
            within.as_deref().and_then(|within| figure(within, called))
        };
        let actual = match (&actual, is_never) {
            (None, false) => None,
            (_, true) => Some((0.0, 0.0, 0.0)),
            (actual, _) => Some((
                of(actual, "rows=").unwrap_or(0.0),
                of(actual, "loops=").unwrap_or(1.0),
                of(actual, "time=").unwrap_or(0.0),
            )),
        };
        let (operation, target, detail) = parts(words);
        steps.push(Step {
            target: target.map(Into::into),
            details: detail.map(Into::into).into_iter().collect(),
            cost: of(&cost, "cost=").unwrap_or(0.0),
            estimated_rows: of(&cost, "rows=").unwrap_or(0.0),
            actual: actual.map(|(rows, loops, total_ms)| Actual {
                rows: Some(rows),
                loops,
                total_ms,
                processes: 1.0,
            }),
            ..step(before.len() / 4, plain(words), operation)
        });
    }
    // A step the server puts no figure on costs what is under it.
    for at in (0..steps.len()).rev() {
        let depth = steps.get(at).map_or(0, |step| step.depth);
        let under = steps
            .iter()
            .skip(at + 1)
            .take_while(|step| step.depth > depth)
            .filter(|step| step.depth == depth + 1);
        let (cost, rows) = under.fold((0.0, 0.0), |(cost, _), step| {
            (cost + step.cost, step.estimated_rows)
        });
        if let Some(step) = steps.get_mut(at)
            && step.cost < cost
        {
            step.cost = cost;
            if step.estimated_rows <= 0.0 {
                step.estimated_rows = rows;
            }
        }
    }
    steps
}

/// A step's words apart: what it does, on what, and with which condition.
fn parts(words: &str) -> (&str, Option<&str>, Option<&str>) {
    if let Some((operation, rest)) = words.split_once(" on ")
        && !operation.contains(['(', ':'])
    {
        let (target, detail) = match rest.split_once(" (") {
            Some((target, _)) => (target, rest.get(target.len() + 1..)),
            None => (rest, None),
        };
        return (operation, Some(target), detail);
    }
    match words.split_once(": ") {
        Some((operation, detail)) => (operation, None, Some(detail)),
        None => (words, None, None),
    }
}

/// The columns an index is asked by: `(customer_id=o.id, status='paid')`,
/// `over (5 < id < 9)`.
fn asked_by(detail: &str) -> String {
    let inside = detail.trim_start_matches('(');
    let inside = inside.split(')').next().unwrap_or(inside);
    let columns: Vec<&str> = inside
        .split(", ")
        .map(|test| test.split(['=', ' ', '<', '>']).next().unwrap_or(test))
        .collect();
    columns.join(" and ")
}

fn kept_aside(table: &str) -> bool {
    table.starts_with('<')
}

fn whole(table: &str) -> Plain {
    if kept_aside(table) {
        return said(
            "Read the rows kept aside",
            "reading the rows kept aside",
            None,
        );
    }
    said(
        &format!("Read {table}"),
        &format!("reading every row of {table}"),
        Some("every row".to_owned()),
    )
}

fn in_order(table: &str, index: &str) -> Plain {
    said(
        &format!("Read {table}"),
        &format!("reading every row of {table}"),
        Some(format!("every row, in the order of {index}")),
    )
}

fn looked_up(table: &str, by: &str, index: &str) -> Plain {
    if kept_aside(table) {
        return said(
            "Look in the rows kept aside",
            "looking in the rows kept aside",
            None,
        );
    }
    let how = match (by, index) {
        ("", "PRIMARY") => "by its key".to_owned(),
        (by, "PRIMARY") => format!("by its key, {by}"),
        ("", index) => format!("a part of {index}"),
        (by, index) => format!("by {by}, found in {index}"),
    };
    said(
        &format!("Look up {table}"),
        &format!("looking up {table}"),
        Some(how),
    )
}

/// `EXPLAIN FORMAT=TREE`'s words for a step, in plain ones.
fn plain(words: &str) -> Plain {
    let (operation, target, detail) = parts(words);
    let lower = operation.to_ascii_lowercase();
    if let Some(target) = target {
        let (table, index) = target.split_once(" using ").unwrap_or((target, ""));
        let index = index.split(" over").next().unwrap_or(index);
        let index = index.trim_end_matches(" (reverse)");
        let by = detail.map_or_default(asked_by);
        if lower.ends_with("table scan") {
            return whole(table);
        }
        if lower.ends_with("range scan") || lower.contains("skip scan") {
            return looked_up(table, "", index);
        }
        if lower.ends_with("index scan") {
            return in_order(table, index);
        }
        if lower.contains("lookup") || lower.contains("search") {
            return looked_up(table, &by, index);
        }
    }
    let starts = |start: &str| lower.starts_with(start);
    let named = |start: usize| words.get(start..).unwrap_or_default();
    if starts("filter") {
        said("Keep some of the rows", "checking each row", None)
    } else if lower.contains("join") {
        let how = lower
            .contains("hash")
            .then(|| "through a table made in memory".to_owned());
        said("Join", "joining", how)
    } else if starts("sort") {
        said(
            "Sort",
            "sorting the rows",
            detail.map(|by| format!("by {by}")),
        )
    } else if starts("group") || starts("aggregate using temporary") {
        said("Group", "grouping the rows", None)
    } else if starts("aggregate") || starts("count rows") {
        said("Add up", "adding up the rows", None)
    } else if starts("window") {
        said(
            "Compare rows beside each other",
            "comparing rows beside each other",
            None,
        )
    } else if starts("limit") {
        said("Stop at the limit", "stopping at the limit", None)
    } else if starts("materialize") || starts("temporary table") || starts("hash") {
        said("Keep rows aside", "keeping rows aside", None)
    } else if starts("remove duplicate") || starts("deduplicate") {
        said("Drop repeats", "dropping repeated rows", None)
    } else if starts("append") || starts("union") {
        said("Put results together", "putting results together", None)
    } else if starts("select #") {
        let how = lower
            .contains("dependent")
            .then(|| "once for every row".to_owned());
        said("Work out a subquery", "working out a subquery", how)
    } else if starts("rows fetched before") || starts("constant row") {
        said("Look up one row", "looking up one row", None)
    } else if starts("zero rows") {
        said(
            "Read nothing",
            "reading nothing",
            Some("no row can match".to_owned()),
        )
    } else if starts("insert into ") {
        said(&format!("Add to {}", named(12)), "adding the rows", None)
    } else if starts("update ") {
        said("Change the rows", "changing the rows", None)
    } else if starts("delete from ") {
        said("Delete the rows", "deleting the rows", None)
    } else {
        said(operation, &lower, None)
    }
}

/// A line of the plain list.
#[derive(Debug)]
pub struct Listed {
    /// Which query of the statement it is of.
    pub id: Box<str>,
    /// `SIMPLE`, `DEPENDENT SUBQUERY`, `UPDATE`.
    pub what: Box<str>,
    /// What the table goes by.
    pub table: Option<Box<str>>,
    /// `ALL`, `ref`.
    pub way: Box<str>,
    pub key: Option<Box<str>>,
    pub rows: f64,
    filtered: f64,
    pub extra: Box<str>,
}

impl Listed {
    /// The rows expected to be kept.
    pub fn kept(&self) -> f64 {
        self.rows * self.filtered / 100.0
    }
}

fn of_list(rows: &[Listed]) -> Vec<Step> {
    let expected = rows.first().map_or(0.0, Listed::kept);
    let top = match rows.first().map(|row| &*row.what) {
        Some("INSERT" | "REPLACE") => said("Add the rows", "adding the rows", None),
        Some("UPDATE") => said("Change the rows", "changing the rows", None),
        Some("DELETE") => said("Delete the rows", "deleting the rows", None),
        _ => said("Give the rows", "giving the rows", None),
    };
    let top = Step {
        estimated_rows: expected,
        ..step(0, top, "statement")
    };
    let reads = rows.iter().filter_map(|row| {
        let table = row.table.as_deref()?;
        // An insert of values reads nothing.
        if matches!(&*row.what, "INSERT" | "REPLACE") {
            return None;
        }
        Some(Step {
            target: Some(table.into()),
            details: Some(row.extra.clone())
                .filter(|extra| !extra.is_empty())
                .into_iter()
                .collect(),
            estimated_rows: row.kept(),
            ..step(
                1,
                reading(table, &row.way, row.key.as_deref(), ""),
                &row.way,
            )
        })
    });
    std::iter::once(top).chain(reads).collect()
}

/// How a table is read, from the way the server calls it.
fn reading(table: &str, way: &str, index: Option<&str>, by: &str) -> Plain {
    match (way, index) {
        ("ALL", _) => whole(table),
        ("index", Some(index)) => in_order(table, index),
        ("system" | "const", _) => said(
            &format!("Look up one row of {table}"),
            &format!("looking up one row of {table}"),
            None,
        ),
        (_, Some(index)) => looked_up(table, by, index),
        _ => whole(table),
    }
}

/// The steps of a plan `MariaDB` wrote as JSON.
fn of_json(said: &str) -> Option<Vec<Step>> {
    let value = json::read(said)?;
    let mut steps = Vec::new();
    walk(value.get("query_block")?, 0, &mut steps);
    Some(steps)
}

fn number(value: &Value, called: &str) -> Option<f64> {
    value.get(called)?.text()?.parse().ok()
}

/// What a step did: `MariaDB` says rows and times over all its loops for
/// a block, and rows a loop for a table. It never says how many rows a
/// block gave, nor anything of a temporary table.
fn did(value: &Value, rows: &str, times: &[&str]) -> Option<Actual> {
    let loops = number(value, "r_loops")?;
    let ms: f64 = times.iter().filter_map(|time| number(value, time)).sum();
    Some(Actual {
        rows: number(value, rows),
        loops,
        total_ms: ms / loops.max(1.0),
        processes: 1.0,
    })
}

/// What is under a member of a plan, step by step.
fn walk(value: &Value, depth: usize, steps: &mut Vec<Step>) {
    match value {
        Value::List(all) => {
            for one in all {
                walk(one, depth, steps);
            }
        }
        Value::Object(members) => {
            let is_block = value.get("select_id").is_some();
            let below = if is_block
                && value
                    .get("table")
                    .is_none_or(|t| t.get("message").is_none())
            {
                let words = if depth == 0 {
                    said("Give the rows", "giving the rows", None)
                } else {
                    said("Work out a subquery", "working out a subquery", None)
                };
                steps.push(Step {
                    cost: number(value, "cost").unwrap_or(0.0),
                    actual: did(value, "r_rows", &["r_total_time_ms"]),
                    ..step(depth, words, "query block")
                });
                depth + 1
            } else {
                depth
            };
            for (called, member) in members {
                inside(called, member, below, steps);
            }
        }
        Value::One(_) => {}
    }
}

fn inside(called: &str, member: &Value, depth: usize, steps: &mut Vec<Step>) {
    let words = match called {
        "table" => {
            table(member, depth, steps);
            return;
        }
        "filesort" => {
            let by = member.get("sort_key").and_then(Value::text);
            said("Sort", "sorting the rows", by.map(|by| format!("by {by}")))
        }
        "temporary_table" => said("Keep rows aside", "keeping rows aside", None),
        "window_functions_computation" => said(
            "Compare rows beside each other",
            "comparing rows beside each other",
            None,
        ),
        "union_result" | "intersect_result" | "except_result" => {
            said("Put results together", "putting results together", None)
        }
        "query_optimization" | "r_engine_stats" => return,
        _ => {
            walk(member, depth, steps);
            return;
        }
    };
    steps.push(Step {
        actual: did(member, "r_output_rows", &["r_total_time_ms"]).filter(|_| called == "filesort"),
        ..step(depth, words, called)
    });
    walk(member, depth + 1, steps);
}

fn table(value: &Value, depth: usize, steps: &mut Vec<Step>) {
    let of = |called: &str| value.get(called).and_then(Value::text);
    let Some(name) = of("table_name") else {
        // "No tables used", "Impossible WHERE".
        if let Some(message) = of("message") {
            steps.push(step(
                depth,
                said("Read no table", "reading no table", None),
                message,
            ));
        }
        return;
    };
    let by: Vec<&str> = value
        .get("used_key_parts")
        .map_or_default(Value::list)
        .iter()
        .filter_map(Value::text)
        .collect();
    let way = of("access_type").unwrap_or("table");
    let kept = number(value, "filtered").unwrap_or(100.0) / 100.0;
    let actual = did(value, "r_rows", &["r_table_time_ms", "r_other_time_ms"]);
    let passed = number(value, "r_filtered").unwrap_or(100.0) / 100.0;
    steps.push(Step {
        target: Some(name.into()),
        details: ["attached_condition", "index_condition"]
            .into_iter()
            .filter_map(|called| of(called).map(Into::into))
            .collect(),
        cost: number(value, "cost").unwrap_or(0.0),
        estimated_rows: number(value, "rows").unwrap_or(0.0) * kept,
        actual: actual.map(|actual| Actual {
            rows: actual.rows.map(|rows| rows * passed),
            ..actual
        }),
        ..step(
            depth,
            if of("access_type").is_some() {
                reading(name, way, of("key"), &by.join(" and "))
            } else {
                said(&format!("Add to {name}"), "adding the rows", None)
            },
            way,
        )
    });
    if let Value::Object(members) = value {
        for (called, member) in members {
            if matches!(member, Value::Object(_) | Value::List(_)) {
                inside(called, member, depth + 1, steps);
            }
        }
    }
}

/// A plan a step a line, with what each is expected to cost or took, and
/// no value of the query's or the data's.
pub fn lines(plan: &Plan) -> Box<[Box<str>]> {
    plan.steps
        .iter()
        .map(|step| {
            let how = step.plain.how.as_deref();
            let how = how.map_or_else(String::new, |how| format!(", {how}"));
            // What it sorts by is of the query's own words.
            let how = if step.plain.does.starts_with("Sort") {
                String::new()
            } else {
                how
            };
            let took = step.actual.map_or_else(String::new, |did| {
                let rows = did
                    .rows
                    .map_or_else(String::new, |rows| format!("{rows:.0} rows, "));
                format!(
                    " (took {:.2} ms a loop, {rows}{:.0} loops)",
                    did.total_ms, did.loops
                )
            });
            format!(
                "{:indent$}{}{how} (cost {:.2}, about {:.0} rows){took}",
                "",
                step.plain.does,
                step.cost,
                step.estimated_rows,
                indent = step.depth * 2
            )
            .into()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_read_with_what_each_step_took() {
        let steps = of_tree(
            "-> Limit: 5 row(s)  (actual time=0.8..2.7 rows=5 loops=1)
    -> Nested loop inner join  (cost=175 rows=267) (actual time=0.8..2.6 rows=5 loops=1)
        -> Filter: ((o.total > 9.00) and (o.doc->'$.a' = 1))  (cost=81.2 rows=267) (actual time=0.1..1 rows=8 loops=1)
            -> Table scan on o  (cost=81.2 rows=800) (actual time=0.1..0.9 rows=800 loops=1)
        -> Single-row index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.25 rows=1) (never executed)\n",
        );
        let does: Vec<(usize, &str, Option<&str>)> = steps
            .iter()
            .map(|s| (s.depth, &*s.plain.does, s.plain.how.as_deref()))
            .collect();
        assert_eq!(
            does,
            [
                (0, "Stop at the limit", None),
                (1, "Join", None),
                (2, "Keep some of the rows", None),
                (3, "Read o", Some("every row")),
                (2, "Look up c", Some("by its key, id")),
            ]
        );
        let top = steps[0].actual.unwrap();
        assert!((top.total_ms - 2.7).abs() < 1e-9 && top.rows == Some(5.0));
        assert!(
            (steps[0].cost - 175.0).abs() < 1e-9,
            "from the step under it"
        );
        assert!(steps[4].actual.unwrap().loops < 0.5);
        assert_eq!(
            of_tree("-> <not executable by iterator executor>\n").len(),
            0
        );
    }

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
        assert_eq!(
            of("Covering index lookup on x using by_c (customer_id=c.id)"),
            told("Look up x", "by customer_id, found in by_c")
        );
        assert_eq!(
            of("Index range scan on t using at over ('2026' <= at)"),
            told("Look up t", "a part of at")
        );
        assert_eq!(
            of("Index scan on t using at (reverse)"),
            told("Read t", "every row, in the order of at")
        );
        assert_eq!(
            of("Table scan on <temporary>"),
            told("Read the rows kept aside", "")
        );
        assert_eq!(of("Sort: t DESC"), told("Sort", "by t DESC"));
        assert_eq!(
            of("Select #2 (subquery in projection; dependent)"),
            told("Work out a subquery", "once for every row")
        );
        assert_eq!(of("Something new: x"), told("Something new", ""));
    }

    #[test]
    fn json_is_read_a_table_at_a_time() {
        let steps = of_json(
            r#"{"query_block": {"select_id": 1, "cost": 0.8, "r_loops": 1, "r_total_time_ms": 3,
              "filesort": {"sort_key": "t desc", "temporary_table": {"nested_loop": [
                {"table": {"table_name": "o", "access_type": "ALL", "loops": 1, "rows": 800,
                  "r_loops": 1, "r_rows": 800, "r_table_time_ms": 1, "r_other_time_ms": 0.5,
                  "filtered": 50, "r_filtered": 25, "attached_condition": "o.total > 9"}},
                {"table": {"table_name": "c", "access_type": "eq_ref", "key": "PRIMARY",
                  "used_key_parts": ["id"], "loops": 800, "rows": 1, "r_loops": 200, "r_rows": 1,
                  "r_table_time_ms": 1, "filtered": 100}}]}}}}"#,
        )
        .unwrap();
        let does: Vec<(usize, &str)> = steps.iter().map(|s| (s.depth, &*s.plain.does)).collect();
        assert_eq!(
            does,
            [
                (0, "Give the rows"),
                (1, "Sort"),
                (2, "Keep rows aside"),
                (3, "Read o"),
                (3, "Look up c"),
            ]
        );
        // What the server doesn't say is never told as none.
        assert_eq!(steps[0].actual.unwrap().rows, None);
        assert_eq!(steps[2].actual, None);
        let o = steps[3].actual.unwrap();
        assert!((o.rows.unwrap() - 200.0).abs() < 1e-9 && (o.total_ms - 1.5).abs() < 1e-9);
        let c = steps[4].actual.unwrap();
        assert!((c.all_ms() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_plans_lines_hold_no_value() {
        let tree = "-> Filter: (c.email = 'ada@x')  (cost=1 rows=1)
    -> Index lookup on c using mail (email='ada@x')  (cost=1 rows=1)";
        let lines = lines(&plan_of(of_tree(tree), PlanKind::Estimated, false));
        assert!(!lines.concat().contains("ada"), "{lines:?}");
    }
}
