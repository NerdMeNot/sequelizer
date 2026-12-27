//! `DuckDB`'s plans, told as steps.

use std::collections::HashMap;

use sequelizer_engine::Dialect;
use sequelizer_engine::json::{self, Scalar, Step as Path};
use sequelizer_engine::plan::{Actual, Explain, Plain, Plan, PlanKind, Step};

use crate::sql::body;
use crate::{Error, Lake, Result};

impl Lake {
    /// How a statement would run, or with `Explain::Run` how it did. A
    /// change that is timed is rolled back, unless the person has a
    /// transaction of their own open: then it is refused, not run in it.
    pub fn explain(&self, sql: &str, how: Explain) -> Result<Plan> {
        if how == Explain::Plan {
            return read(&self.person, sql, how);
        }
        if self.transaction().is_open() {
            // Undone with theirs, or kept with it, neither of which they
            // asked for; a read changes nothing either way.
            let plan = read(&self.person, sql, Explain::Plan)?;
            if plan.writes {
                return Err(Error::Refused(
                    "Timing a change rolls it back, which would end your transaction. \
                     Commit or roll back first."
                        .into(),
                ));
            }
            return read(&self.person, sql, how);
        }
        self.person.execute_batch("BEGIN")?;
        let plan = read(&self.person, sql, how);
        self.person.execute_batch("ROLLBACK")?;
        plan
    }
}

/// One step as `DuckDB` gives it.
#[derive(Debug, Default)]
pub(crate) struct Node {
    pub depth: usize,
    pub name: Box<str>,
    /// `Table`, `Filters`, `Projections`…, a list's values one after
    /// another.
    pub extra: Vec<(Box<str>, Box<str>)>,
    seconds: f64,
    rows: Option<f64>,
}

impl Node {
    pub(crate) fn extra<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.extra
            .iter()
            .filter(move |(name, _)| **name == *key)
            .map(|(_, value)| &**value)
    }
}

/// A plan's nodes, each before its children, and how long planning and
/// running took, in seconds.
pub(crate) struct Nodes {
    pub steps: Vec<Node>,
    planning: Option<f64>,
    running: Option<f64>,
}

pub(crate) fn nodes(connection: &duckdb::Connection, sql: &str, how: Explain) -> Result<Nodes> {
    // DuckDB runs every statement but the last as it prepares them, and
    // EXPLAIN is only the first's: `SELECT 1; DELETE …` would delete.
    if sequelizer_sql::statements(Dialect::DuckDb, sql).len() != 1 {
        return Err(Error::Refused(
            "Only one statement can be planned at a time.".into(),
        ));
    }
    let explain = match how {
        Explain::Plan => "EXPLAIN (FORMAT JSON) ",
        Explain::Run => "EXPLAIN (ANALYZE, FORMAT JSON) ",
    };
    let text: String = connection
        .query_row(&format!("{explain}{}", body(sql)), [], |row| row.get(1))
        .map_err(|error| Error::from(error).after(explain.len()))?;
    nodes_of(&text).ok_or_else(|| Error::Unexpected("DuckDB gave a plan that doesn't read".into()))
}

fn nodes_of(text: &str) -> Option<Nodes> {
    let lines = json::lines(text)?;
    let mut nodes: Vec<Node> = Vec::new();
    let mut at: HashMap<&[Path], usize> = HashMap::new();
    let (mut planning, mut running) = (None, None);
    for line in &lines {
        let (Some(path), Some(scalar)) = (line.path.as_deref(), &line.scalar) else {
            continue;
        };
        let figure = || scalar_text(scalar).parse::<f64>().ok();
        if let [Path::Key(part), Path::Key(field)] = path
            && &**field == "total_time"
        {
            match &**part {
                "planner" => planning = figure(),
                "query" => running = figure(),
                _ => {}
            }
        }
        let Some((node, field, depth)) = placed(path) else {
            continue;
        };
        let index = *at.entry(node).or_insert_with(|| {
            nodes.push(Node {
                depth,
                ..Node::default()
            });
            nodes.len() - 1
        });
        let Some(node) = nodes.get_mut(index) else {
            continue;
        };
        match field {
            [Path::Key(key)] => match &**key {
                "name" => node.name = scalar_text(scalar).trim().into(),
                "timing" => node.seconds = figure().unwrap_or(0.0),
                "intermediate_rows" => node.rows = figure(),
                _ => {}
            },
            [Path::Key(extra), Path::Key(key), ..] if &**extra == "extra_info" => {
                // Kept beyond the text it was read from.
                node.extra.push((key.clone(), scalar_text(scalar).into()));
            }
            _ => {}
        }
    }
    // Every step has a name, or this isn't a plan.
    let named = nodes.iter().all(|node| !node.name.is_empty());
    (named && !nodes.is_empty()).then_some(Nodes {
        steps: nodes,
        planning,
        running,
    })
}

fn scalar_text(scalar: &Scalar) -> &str {
    scalar.text().unwrap_or_default()
}

/// A path as the node it is in, what of the node it is, and how deep the
/// node lies.
fn placed(path: &[Path]) -> Option<(&[Path], &[Path], usize)> {
    let is_child = |step: &Path| matches!(step, Path::Key(key) if &**key == "children");
    let depth = path.iter().filter(|step| is_child(step)).count();
    let start = match path.iter().rposition(is_child) {
        Some(children) => children + 2,
        None => match path {
            [Path::Index(_), ..] => 1,
            [Path::Key(key), Path::Index(_), ..] if &**key == "operator" => 2,
            _ => return None,
        },
    };
    Some((path.get(..start)?, path.get(start..)?, depth))
}

/// Reads a plan as steps.
pub(crate) fn read(connection: &duckdb::Connection, sql: &str, how: Explain) -> Result<Plan> {
    Ok(plan_of(nodes(connection, sql, how)?, how))
}

/// Steps `EXPLAIN ANALYZE` puts around the statement's own.
const WRAPPERS: [&str; 4] = ["EXECUTE", "RESULT_COLLECTOR", "EXPLAIN_ANALYZE", "QUERY"];

fn plan_of(read: Nodes, how: Explain) -> Plan {
    let nodes = read.steps;
    let wrapped = nodes
        .iter()
        .take_while(|node| WRAPPERS.contains(&&*node.name))
        .count();
    let own: Vec<Node> = nodes.into_iter().skip(wrapped).collect();
    let top = own.first().map_or(0, |node| node.depth);
    let steps: Vec<Step> = own
        .iter()
        .enumerate()
        .map(|(at, node)| {
            // DuckDB times each step alone; a step here has its children's
            // time in it.
            let under = || {
                std::iter::once(node).chain(
                    own.iter()
                        .skip(at + 1)
                        .take_while(|below| below.depth > node.depth),
                )
            };
            let estimated = estimate(node);
            let ms: f64 = under().map(|step| step.seconds * 1000.0).sum();
            Step {
                depth: node.depth.saturating_sub(top),
                plain: plain(node),
                operation: node.name.to_ascii_lowercase().replace('_', " ").into(),
                target: node.extra("Table").next().map(|table| short(table).into()),
                details: details(node),
                // It says no cost: the rows a step and those below it
                // handle stand for it.
                cost: under().map(estimate).sum(),
                estimated_rows: estimated,
                actual: (how == Explain::Run).then_some(Actual {
                    rows: node.rows,
                    loops: 1.0,
                    total_ms: ms,
                    processes: 1.0,
                }),
                buffers: None,
            }
        })
        .collect();
    let writes = own.iter().any(|node| writes(&node.name));
    Plan {
        kind: match how {
            Explain::Plan => PlanKind::Estimated,
            Explain::Run => PlanKind::Analyzed,
        },
        steps,
        planning_ms: read.planning.map(|s| s * 1000.0),
        execution_ms: read.running.map(|s| s * 1000.0),
        writes,
    }
}

fn estimate(node: &Node) -> f64 {
    node.extra("Estimated Cardinality")
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0.0)
}

fn writes(name: &str) -> bool {
    [
        "INSERT",
        "DELETE",
        "UPDATE",
        "MERGE_INTO",
        "COPY_TO",
        "CREATE",
        "DROP",
        "ALTER",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// `sales.orders` of `shop.sales.orders`.
fn short(table: &str) -> &str {
    table.split_once('.').map_or(table, |(_, rest)| rest)
}

fn details(node: &Node) -> Vec<Box<str>> {
    node.extra
        .iter()
        .filter(|(key, value)| {
            !matches!(&**key, "Table" | "Estimated Cardinality") && !value.is_empty()
        })
        .fold(Vec::<(&str, String)>::new(), |mut lines, (key, value)| {
            match lines.last_mut() {
                Some((last, text)) if **last == **key => {
                    text.push_str(", ");
                    text.push_str(value);
                }
                _ => lines.push((key, value.to_string())),
            }
            lines
        })
        .into_iter()
        .map(|(key, value)| format!("{key}: {value}").into())
        .collect()
}

/// A step in words anyone reads.
fn plain(node: &Node) -> Plain {
    let table = node.extra("Table").next().map(short);
    let joined = |key: &'static str| {
        let all: Vec<&str> = node.extra(key).collect();
        (!all.is_empty()).then(|| all.join(", "))
    };
    let say = |does: &str, doing: &str, how: Option<String>| Plain {
        does: does.into(),
        doing: doing.into(),
        how: how.map(Into::into),
    };
    let name = &*node.name;
    if let Some(table) = table.filter(|_| name.contains("SCAN")) {
        let files = node.extra("Total Files Read").next();
        let keeping = joined("Filters").map(|filters| format!("keeping {filters}"));
        let how = match (files, keeping) {
            (Some("1"), Some(keeping)) => Some(format!("1 file, {keeping}")),
            (Some("1"), None) => Some("1 file".to_owned()),
            (Some(files), Some(keeping)) => Some(format!("{files} files, {keeping}")),
            (Some(files), None) => Some(format!("{files} files")),
            (None, keeping) => keeping,
        };
        return say(&format!("Read {table}"), &format!("reading {table}"), how);
    }
    let groups = || joined("Groups").filter(|groups| !groups.starts_with('#'));
    match name {
        "FILTER" => say(
            "Keep matching rows",
            "keeping matching rows",
            joined("Expression"),
        ),
        "PROJECTION" => say("Work out columns", "working out columns", None),
        "HASH_JOIN"
        | "NESTED_LOOP_JOIN"
        | "PIECEWISE_MERGE_JOIN"
        | "IE_JOIN"
        | "BLOCKWISE_NL_JOIN" => say("Match rows", "matching rows", joined("Conditions")),
        "CROSS_PRODUCT" => say(
            "Pair every row with every other",
            "pairing every row with every other",
            None,
        ),
        "HASH_GROUP_BY"
        | "PERFECT_HASH_GROUP_BY"
        | "PARTITIONED_AGGREGATE"
        | "STREAMING_GROUP_BY" => say("Group rows", "grouping rows", groups()),
        "UNGROUPED_AGGREGATE" | "SIMPLE_AGGREGATE" => {
            say("Add up", "adding up", joined("Aggregates"))
        }
        "ORDER_BY" => say("Sort rows", "sorting rows", joined("Order By")),
        "TOP_N" => say(
            "Keep the first rows",
            "keeping the first rows",
            joined("Order By"),
        ),
        "LIMIT" | "STREAMING_LIMIT" => say("Stop after enough rows", "taking the first rows", None),
        "WINDOW" | "STREAMING_WINDOW" => say(
            "Work out figures over neighbouring rows",
            "working out figures over neighbouring rows",
            None,
        ),
        "UNION" => say("Put results together", "putting results together", None),
        "UNNEST" => say("Open up lists", "opening up lists", None),
        "DUCKLAKE_INSERT" => say("Write new files", "writing new files", None),
        "DUCKLAKE_DELETE" => say("Mark rows deleted", "marking rows deleted", None),
        name => {
            let words = name.to_ascii_lowercase().replace('_', " ");
            say(&sentence(&words), &words, None)
        }
    }
}

fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESTIMATED: &str = r##"[{"name":"HASH_GROUP_BY","children":[{"name":"DUCKLAKE_SCAN",
        "children":[],"extra_info":{"Table":"shop.sales.orders","Projections":["status","id"],
        "Filters":"(id > 5)","Estimated Cardinality":"100"}}],
        "extra_info":{"Groups":"#0","Estimated Cardinality":"5"}}]"##;

    #[test]
    fn an_estimate_is_read_in_order_with_what_each_step_reads() {
        let plan = plan_of(nodes_of(ESTIMATED).unwrap(), Explain::Plan);
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(&*plan.steps[0].plain.does, "Group rows");
        let scan = &plan.steps[1];
        assert_eq!((scan.depth, scan.estimated_rows), (1, 100.0));
        assert_eq!(scan.target.as_deref(), Some("sales.orders"));
        assert_eq!(&*scan.details[0], "Projections: status, id");
        assert_eq!(scan.plain.how.as_deref(), Some("keeping (id > 5)"));
        assert!(
            plan.headline().contains("reading sales.orders"),
            "{}",
            plan.headline()
        );
        assert!(!plan.writes);
    }

    #[test]
    fn a_timed_plan_adds_each_steps_time_to_those_above() {
        let text = r#"{"operator":[{"name":"EXECUTE ","children":[{"name":"RESULT_COLLECTOR","children":[{"name":"EXPLAIN_ANALYZE",
            "children":[{"extra_info":{},"intermediate_rows":5,"name":"TOP_N","timing":0.001,
            "children":[{"name":"DUCKLAKE_SCAN","timing":0.004,"intermediate_rows":10,
            "extra_info":{"Table":"a.b.c","Total Files Read":"3"},"children":[]}]}]}]}]}],
            "planner":{"total_time":0.002},"query":{"total_time":0.01}}"#;
        let plan = plan_of(nodes_of(text).unwrap(), Explain::Run);
        assert_eq!(plan.steps.len(), 2);
        let ms: Vec<f64> = plan
            .steps
            .iter()
            .filter_map(|s| Some(s.actual?.total_ms))
            .collect();
        assert!(
            (ms[0] - 5.0).abs() < 1e-9 && (ms[1] - 4.0).abs() < 1e-9,
            "{ms:?}"
        );
        assert_eq!(plan.execution_ms, Some(10.0));
        assert_eq!(plan.steps[1].plain.how.as_deref(), Some("3 files"));
    }

    #[test]
    fn what_isnt_a_plan_is_refused_not_guessed() {
        assert!(nodes_of("").is_none());
        assert!(nodes_of("{}").is_none());
        assert!(nodes_of("[1, 2]").is_none());
    }
}
