//! Plans: `EXPLAIN (FORMAT JSON)` read into the engine-neutral [`Plan`].
//!
//! The statement is first prepared on its own, through the extended
//! protocol, which takes exactly one statement: text holding two is
//! refused there, before any EXPLAIN is sent, so explaining `SELECT 1;
//! DROP TABLE t` never drops anything. The prepared statement also says
//! whether it has parameters (`$1`), which only a generic plan can take.
//!
//! A plan with actual numbers runs the statement, so it always runs
//! inside a transaction (or, in the person's own, a savepoint) that is
//! rolled back: a write explained this way changes nothing.

use sequelizer_engine::json::{self, Scalar, Step as Path};
use sequelizer_engine::plan::{Actual, Buffers, Explain, Plan, PlanKind, Step};
use tokio_postgres::SimpleQueryMessage;

use crate::{Error, Result, Server};

mod plain;
pub(crate) mod scans;

/// Inside the person's transaction, an explain is undone to this.
const SAVEPOINT_BEGIN: &str = "SAVEPOINT sequelizer_explain";
const SAVEPOINT_END: &str =
    "ROLLBACK TO SAVEPOINT sequelizer_explain; RELEASE SAVEPOINT sequelizer_explain";

impl Server {
    /// The plan for `sql`, one statement. A statement with parameters
    /// gets a generic plan where the server can make one (16+), and is
    /// never run.
    ///
    /// In the person's transaction, all of it happens inside a savepoint
    /// that is rolled back, so even a statement that fails to plan leaves
    /// their transaction as it was. Two round trips either way: each step
    /// is sent with the one after it.
    pub async fn explain(&mut self, sql: &str, how: Explain) -> Result<Plan> {
        // A cursor of ours would sit in the transaction a run rolls back.
        self.close_rows().await?;
        let guarded = self.in_transaction;
        // One statement, or an error before anything runs.
        let prepared = if guarded {
            let (begun, prepared) = tokio::join!(
                self.client.batch_execute(SAVEPOINT_BEGIN),
                self.client.prepare(sql),
            );
            begun?;
            match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    self.client.batch_execute(SAVEPOINT_END).await?;
                    return Err(error.into());
                }
            }
        } else {
            self.client.prepare(sql).await?
        };
        let parameters = prepared.params().len();
        drop(prepared);
        let kind = match (how, parameters) {
            (Explain::Plan, 0) => Ok(PlanKind::Estimated),
            (Explain::Run, 0) => Ok(PlanKind::Analyzed),
            (_, _) if self.capabilities().generic_plan => Ok(PlanKind::Generic),
            (_, n) => Err(Error::Parameters(n)),
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(error) => {
                if guarded {
                    self.client.batch_execute(SAVEPOINT_END).await?;
                }
                return Err(error);
            }
        };
        let options = match kind {
            PlanKind::Estimated => "FORMAT JSON",
            PlanKind::Analyzed => "ANALYZE, BUFFERS, FORMAT JSON",
            PlanKind::Generic => "GENERIC_PLAN, FORMAT JSON",
        };
        let text = format!("EXPLAIN ({options}) {sql}");
        // Sent together: the end follows whatever the EXPLAIN does.
        let messages = if guarded {
            let (ran, ended) = tokio::join!(
                self.client.simple_query(&text),
                self.client.batch_execute(SAVEPOINT_END),
            );
            ended?;
            ran?
        } else if kind == PlanKind::Analyzed {
            let (begun, ran, ended) = tokio::join!(
                self.client.batch_execute("BEGIN"),
                self.client.simple_query(&text),
                self.client.batch_execute("ROLLBACK"),
            );
            begun?;
            ended?;
            ran?
        } else {
            self.client.simple_query(&text).await?
        };
        let document = messages
            .iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0),
                _ => None,
            })
            .ok_or_else(|| Error::Unexpected("an EXPLAIN without a plan".into()))?;
        read(document, kind)
    }
}

/// A plan from `EXPLAIN (FORMAT JSON)`'s document.
pub fn read(document: &str, kind: PlanKind) -> Result<Plan> {
    let Read {
        builders,
        planning_ms,
        execution_ms,
    } = nodes(document)?;
    let writes = builders.iter().any(|b| b.operation.is_some());
    let joined: Vec<Option<Box<str>>> = (0..builders.len())
        .map(|at| brings_in(&builders, at))
        .collect();
    let mut steps: Vec<Step> = builders
        .into_iter()
        .zip(joined)
        .map(|(builder, joined)| builder.finish(joined.as_deref()))
        .collect();
    share_out_workers(&mut steps);
    Ok(Plan {
        kind,
        steps,
        planning_ms,
        execution_ms,
        writes,
    })
}

/// A plan's document, its steps in tree order; never none.
struct Read {
    builders: Vec<Builder>,
    planning_ms: Option<f64>,
    execution_ms: Option<f64>,
}

fn nodes(document: &str) -> Result<Read> {
    let unreadable = || Error::Unexpected("a plan in a form this build cannot read".into());
    let lines = json::lines(document).ok_or_else(unreadable)?;
    let (mut planning_ms, mut execution_ms) = (None, None);
    // The steps read so far down to the current one: each one's place
    // (its index under each "Plans") and its index in the plan.
    let mut open: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut builders: Vec<Builder> = Vec::new();
    for line in &lines {
        let Some(path) = line.path.as_deref() else {
            continue;
        };
        let Some(rest) = path.strip_prefix(&[Path::Index(0)]) else {
            continue;
        };
        match rest {
            [Path::Key(key)] => {
                let number = line.scalar.as_ref().and_then(number);
                match &**key {
                    "Planning Time" => planning_ms = number,
                    "Execution Time" => execution_ms = number,
                    _ => {}
                }
            }
            [Path::Key(root), inside @ ..] if &**root == "Plan" => {
                let (place, field) = split(inside);
                let depth = place.len();
                let at = match open.get(depth) {
                    Some((seen, at)) if *seen == place => *at,
                    _ => {
                        open.truncate(depth);
                        builders.push(Builder::new(depth));
                        let at = builders.len() - 1;
                        open.push((place, at));
                        at
                    }
                };
                if let (Some(builder), Some(scalar)) = (builders.get_mut(at), &line.scalar) {
                    builder.take(field, scalar);
                }
            }
            _ => {}
        }
    }
    if builders.is_empty() {
        return Err(unreadable());
    }
    Ok(Read {
        builders,
        planning_ms,
        execution_ms,
    })
}

/// The table a join at `at` brings to the rows it has: what its second
/// input reads, where that is one thing.
fn brings_in(builders: &[Builder], at: usize) -> Option<Box<str>> {
    let join = builders.get(at).filter(|b| {
        matches!(
            b.node_type.as_deref(),
            Some("Hash Join" | "Merge Join" | "Nested Loop")
        )
    })?;
    let under = || {
        builders
            .iter()
            .skip(at + 1)
            .take_while(|b| b.depth > join.depth)
    };
    let second = under()
        .enumerate()
        .filter(|(_, b)| b.depth == join.depth + 1)
        .nth(1)
        .map(|(i, _)| i)?;
    let mut read = under().skip(second).filter_map(Builder::reads);
    let only = read.next()?;
    // The name is kept with the join's step.
    read.next().is_none().then(|| only.into())
}

/// Steps under a parallel gather ran in its workers and its leader at
/// once: each is told how many processes shared its loops.
fn share_out_workers(steps: &mut [Step]) {
    // The gathers open above the current step: their depth and processes.
    let mut gathers: Vec<(usize, f64)> = Vec::new();
    for step in steps.iter_mut() {
        while gathers
            .last()
            .is_some_and(|(depth, _)| *depth >= step.depth)
        {
            gathers.pop();
        }
        if let (Some((_, processes)), Some(actual)) = (gathers.last(), step.actual.as_mut()) {
            actual.processes = *processes;
        }
        if step.operation.starts_with("Gather") {
            // The leader takes part too, unless told not to; a worker count
            // the server left out counts as none.
            let launched = step
                .details
                .iter()
                .find_map(|d| d.strip_prefix("Workers Launched: "))
                .and_then(|n| n.parse::<f64>().ok())
                .unwrap_or(0.0);
            gathers.push((step.depth, launched + 1.0));
        }
    }
}

/// A path inside a step: where the step is (its index under each
/// "Plans" on the way down) and the field after it.
fn split(mut inside: &[Path]) -> (Vec<usize>, &[Path]) {
    let mut place = Vec::new();
    while let [Path::Key(key), Path::Index(at), rest @ ..] = inside {
        if &**key != "Plans" {
            break;
        }
        place.push(*at);
        inside = rest;
    }
    (place, inside)
}

fn number(scalar: &Scalar) -> Option<f64> {
    match scalar {
        Scalar::Number(text) => text.parse().ok(),
        _ => None,
    }
}

fn text(scalar: &Scalar) -> Option<&str> {
    match scalar {
        Scalar::Text(text) => Some(text),
        _ => None,
    }
}

/// The details a step shows, in the order shown, as PostgreSQL's own text
/// format names them.
const DETAILS: [&str; 16] = [
    "Hash Cond",
    "Merge Cond",
    "Index Cond",
    "Recheck Cond",
    "Join Filter",
    "Filter",
    "Rows Removed by Filter",
    "Rows Removed by Join Filter",
    "Rows Removed by Index Recheck",
    "Sort Key",
    "Presorted Key",
    "Group Key",
    "Sort Method",
    "Heap Fetches",
    "Workers Planned",
    "Workers Launched",
];

/// A step's fields as they are read.
struct Builder {
    depth: usize,
    node_type: Option<Box<str>>,
    /// What a `ModifyTable` step does: "Insert", "Update", "Delete", "Merge".
    operation: Option<Box<str>>,
    join_type: Option<Box<str>>,
    strategy: Option<Box<str>>,
    backward: bool,
    schema: Option<Box<str>>,
    relation: Option<Box<str>>,
    alias: Option<Box<str>>,
    index: Option<Box<str>>,
    function: Option<Box<str>>,
    cte: Option<Box<str>>,
    subplan: Option<Box<str>>,
    /// Each of [`DETAILS`]'s values, at its index there.
    details: [Option<String>; DETAILS.len()],
    sort_space: Option<String>,
    cost: f64,
    estimated_rows: f64,
    rows: Option<f64>,
    loops: Option<f64>,
    total_ms: Option<f64>,
    hit: Option<u64>,
    read: Option<u64>,
}

impl Builder {
    fn new(depth: usize) -> Self {
        Self {
            depth,
            node_type: None,
            operation: None,
            join_type: None,
            strategy: None,
            backward: false,
            schema: None,
            relation: None,
            alias: None,
            index: None,
            function: None,
            cte: None,
            subplan: None,
            details: Default::default(),
            sort_space: None,
            cost: 0.0,
            estimated_rows: 0.0,
            rows: None,
            loops: None,
            total_ms: None,
            hit: None,
            read: None,
        }
    }

    /// One field: `field` is its key, then an index for a list's item.
    fn take(&mut self, field: &[Path], scalar: &Scalar) {
        let Some(Path::Key(key)) = field.first() else {
            return;
        };
        let owned = || text(scalar).map(Box::from);
        let blocks = || match scalar {
            Scalar::Number(count) => count.parse::<u64>().ok(),
            _ => None,
        };
        match &**key {
            "Node Type" => self.node_type = owned(),
            "Operation" => self.operation = owned(),
            "Join Type" => self.join_type = owned(),
            "Strategy" => self.strategy = owned(),
            "Scan Direction" => self.backward = text(scalar) == Some("Backward"),
            "Schema" => self.schema = owned(),
            "Relation Name" => self.relation = owned(),
            "Alias" => self.alias = owned(),
            "Index Name" => self.index = owned(),
            "Function Name" => self.function = owned(),
            "CTE Name" => self.cte = owned(),
            "Subplan Name" => self.subplan = owned(),
            "Total Cost" => self.cost = number(scalar).unwrap_or(0.0),
            "Plan Rows" => self.estimated_rows = number(scalar).unwrap_or(0.0),
            "Actual Rows" => self.rows = number(scalar),
            "Actual Loops" => self.loops = number(scalar),
            "Actual Total Time" => self.total_ms = number(scalar),
            "Shared Hit Blocks" => self.hit = blocks(),
            "Shared Read Blocks" => self.read = blocks(),
            "Sort Space Used" => {
                self.sort_space = number(scalar).map(|kb| format!("{kb} kB"));
            }
            other => {
                let Some(at) = DETAILS.iter().position(|d| *d == other) else {
                    return;
                };
                let value = match scalar {
                    Scalar::Text(t) | Scalar::Number(t) => t.to_string(),
                    Scalar::Bool(b) => b.to_string(),
                    Scalar::Null => return,
                };
                // A list (Sort Key, Group Key) is read an item at a time.
                if let Some(slot) = self.details.get_mut(at) {
                    match slot {
                        Some(before) if field.len() > 1 => {
                            before.push_str(", ");
                            before.push_str(&value);
                        }
                        _ => *slot = Some(value),
                    }
                }
            }
        }
    }

    /// The operation as PostgreSQL's text format names it: "Hash Left
    /// Join", `HashAggregate`, "Index Scan Backward".
    fn operation(&self) -> String {
        let node = self.node_type.as_deref().unwrap_or("Step");
        let joined = self.join_type.as_deref().filter(|j| *j != "Inner");
        // A write is named by what it does, as the text format does:
        // "Delete on orders".
        if let Some(operation) = self.operation.as_deref() {
            return operation.to_owned();
        }
        match (node, joined, self.strategy.as_deref()) {
            ("Nested Loop", Some(join), _) => format!("Nested Loop {join} Join"),
            (node, Some(join), _) if node.ends_with(" Join") => {
                format!("{} {join} Join", node.trim_end_matches(" Join"))
            }
            ("Aggregate", _, Some("Hashed")) => "HashAggregate".to_owned(),
            ("Aggregate", _, Some("Sorted")) => "GroupAggregate".to_owned(),
            ("Aggregate", _, Some("Mixed")) => "MixedAggregate".to_owned(),
            (node, _, _) if self.backward => format!("{node} Backward"),
            (node, _, _) => node.to_owned(),
        }
    }

    /// One of [`DETAILS`], where the step has it.
    fn detail(&self, name: &str) -> Option<&str> {
        DETAILS
            .iter()
            .zip(&self.details)
            .find(|(detail, _)| **detail == name)
            .and_then(|(_, value)| value.as_deref())
    }

    /// What the step works on: `using orders_pkey on orders o`.
    fn target(&self) -> Option<Box<str>> {
        let on = self
            .relation
            .as_deref()
            .or(self.function.as_deref())
            .or(self.cte.as_deref())
            .map(|name| match self.alias.as_deref() {
                Some(alias) if alias != name => format!("on {name} {alias}"),
                _ => format!("on {name}"),
            });
        let using = self.index.as_deref().map(|index| format!("using {index}"));
        match (using, on) {
            (Some(using), Some(on)) => Some(format!("{using} {on}").into()),
            (one, other) => one.or(other).map(Into::into),
        }
    }

    fn finish(self, joined: Option<&str>) -> Step {
        let plain = self.plain(joined);
        let operation = self.operation().into();
        let target = self.target();
        let details = self
            .subplan
            .iter()
            .map(ToString::to_string)
            .chain(
                DETAILS
                    .iter()
                    .zip(&self.details)
                    .filter_map(|(name, value)| {
                        let value = value.as_deref()?;
                        // Nothing removed is nothing to say.
                        if name.starts_with("Rows Removed") && value == "0" {
                            return None;
                        }
                        Some(match (*name, &self.sort_space) {
                            ("Sort Method", Some(space)) => format!("Sort: {value}, {space}"),
                            _ => format!("{name}: {value}"),
                        })
                    }),
            )
            .map(Into::into)
            .collect();
        let actual = match (self.rows, self.loops, self.total_ms) {
            (Some(rows), Some(loops), total) => Some(Actual {
                rows: Some(rows),
                loops,
                total_ms: total.unwrap_or(0.0),
                // Set for the steps under a gather once all are read.
                processes: 1.0,
            }),
            _ => None,
        };
        let buffers = match (self.hit, self.read) {
            (None, None) => None,
            (hit, read) => Some(Buffers {
                hit: hit.unwrap_or(0),
                read: read.unwrap_or(0),
            }),
        };
        Step {
            depth: self.depth,
            plain,
            operation,
            target,
            details,
            cost: self.cost,
            estimated_rows: self.estimated_rows,
            actual,
            buffers,
        }
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::plan::PlanKind;

    use super::read;

    /// `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` of a join, trimmed.
    const ANALYZED: &str = r#"[
      {
        "Plan": {
          "Node Type": "Limit", "Parallel Aware": false,
          "Startup Cost": 10.0, "Total Cost": 120.5, "Plan Rows": 20, "Plan Width": 8,
          "Actual Startup Time": 0.5, "Actual Total Time": 2840.0,
          "Actual Rows": 20, "Actual Loops": 1,
          "Shared Hit Blocks": 2031616, "Shared Read Blocks": 51840,
          "Plans": [
            {
              "Node Type": "Hash Join", "Parent Relationship": "Outer",
              "Join Type": "Left", "Total Cost": 120.0, "Plan Rows": 41,
              "Actual Total Time": 2839.9, "Actual Rows": 38, "Actual Loops": 1,
              "Hash Cond": "(i.order_id = o.id)",
              "Plans": [
                {
                  "Node Type": "Seq Scan", "Relation Name": "order_items",
                  "Alias": "i", "Total Cost": 100.0, "Plan Rows": 131000000,
                  "Actual Total Time": 2641.1, "Actual Rows": 131022410, "Actual Loops": 1,
                  "Filter": "(i.qty > 0)", "Rows Removed by Filter": 12,
                  "Rows Removed by Index Recheck": 0
                },
                {
                  "Node Type": "Hash", "Total Cost": 2.0, "Plan Rows": 15,
                  "Actual Total Time": 0.09, "Actual Rows": 14, "Actual Loops": 1,
                  "Plans": [
                    {
                      "Node Type": "Index Scan", "Scan Direction": "Backward",
                      "Index Name": "orders_customer_placed_idx",
                      "Relation Name": "orders", "Alias": "o",
                      "Total Cost": 1.5, "Plan Rows": 15,
                      "Actual Total Time": 0.08, "Actual Rows": 14, "Actual Loops": 1,
                      "Index Cond": "(customer_id = 88213)"
                    }
                  ]
                }
              ]
            },
            {
              "Node Type": "Sort", "Total Cost": 0.5, "Plan Rows": 1,
              "Sort Key": ["o.placed_at DESC", "o.id"],
              "Sort Method": "top-N heapsort", "Sort Space Used": 27, "Sort Space Type": "Memory"
            }
          ]
        },
        "Planning Time": 0.42,
        "Triggers": [],
        "Execution Time": 2840.3
      }
    ]"#;

    #[test]
    fn a_plan_is_read_in_tree_order_with_its_numbers() {
        let plan = read(ANALYZED, PlanKind::Analyzed).unwrap();
        let shape: Vec<(usize, &str, Option<&str>)> = plan
            .steps
            .iter()
            .map(|s| (s.depth, &*s.operation, s.target.as_deref()))
            .collect();
        assert_eq!(
            shape,
            [
                (0, "Limit", None),
                (1, "Hash Left Join", None),
                (2, "Seq Scan", Some("on order_items i")),
                (2, "Hash", None),
                (
                    3,
                    "Index Scan Backward",
                    Some("using orders_customer_placed_idx on orders o")
                ),
                (1, "Sort", None),
            ]
        );
        assert_eq!(plan.execution_ms, Some(2840.3));
        assert_eq!(plan.planning_ms, Some(0.42));
        let scan = &plan.steps[2];
        assert_eq!(scan.actual.and_then(|a| a.rows), Some(131_022_410.0));
        assert_eq!(
            scan.details.iter().map(|d| &**d).collect::<Vec<_>>(),
            ["Filter: (i.qty > 0)", "Rows Removed by Filter: 12"]
        );
        let root = plan.steps[0].buffers.unwrap();
        assert_eq!((root.hit, root.read), (2_031_616, 51_840));
        assert_eq!(
            &*plan.steps[5].details[0],
            "Sort Key: o.placed_at DESC, o.id"
        );
        assert_eq!(&*plan.steps[5].details[1], "Sort: top-N heapsort, 27 kB");
        // Never ran (no actual fields): no actual numbers.
        assert_eq!(plan.steps[5].actual, None);
        assert_eq!(plan.worst(), Some(2));
    }

    #[test]
    fn steps_are_said_in_plain_words_and_a_join_by_what_it_brings_in() {
        let plan = read(
            r#"[{"Plan": {"Node Type": "Sort", "Sort Key": ["(count(*)) DESC"],
              "Sort Method": "external merge", "Total Cost": 9, "Plan Rows": 9, "Plans": [
              {"Node Type": "Aggregate", "Strategy": "Hashed", "Group Key": ["c.country"],
               "Total Cost": 8, "Plan Rows": 9, "Plans": [
              {"Node Type": "Hash Join", "Join Type": "Inner", "Hash Cond": "(o.customer_id = c.id)",
               "Total Cost": 7, "Plan Rows": 9, "Plans": [
              {"Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "o",
               "Filter": "(o.status = 'paid'::text)", "Total Cost": 5, "Plan Rows": 9},
              {"Node Type": "Hash", "Total Cost": 1, "Plan Rows": 9, "Plans": [
              {"Node Type": "Index Scan", "Relation Name": "customers", "Alias": "c",
               "Index Name": "customers_pkey", "Index Cond": "(c.id > 5)",
               "Total Cost": 1, "Plan Rows": 9}]}]}]}]}}]"#,
            PlanKind::Estimated,
        )
        .unwrap();
        let said: Vec<(&str, Option<&str>)> = plan
            .steps
            .iter()
            .map(|step| (&*step.plain.does, step.plain.how.as_deref()))
            .collect();
        assert_eq!(
            said,
            [
                (
                    "Sort",
                    Some("by count(*), highest first, too big for memory so on disk")
                ),
                ("Group", Some("by c.country")),
                ("Join customers", Some("where o.customer_id = c.id")),
                ("Read orders", Some("every row, keeping o.status = 'paid'")),
                ("Make a lookup", None),
                (
                    "Read customers",
                    Some("by index customers_pkey, where c.id > 5")
                ),
            ]
        );
        assert_eq!(plan.headline(), "Most of it would be reading orders");
    }

    #[test]
    fn what_is_not_a_plan_is_an_error_not_a_panic() {
        for document in [
            "",
            "[]",
            "[{}]",
            "{\"Plan\": 1}",
            "[{\"Plan\": {",
            "nonsense",
        ] {
            assert!(read(document, PlanKind::Estimated).is_err(), "{document}");
        }
    }

    #[test]
    fn a_write_is_named_by_what_it_does_and_marks_the_plan() {
        let plan = read(
            r#"[{"Plan": {"Node Type": "ModifyTable", "Operation": "Delete",
                "Relation Name": "t", "Alias": "t", "Total Cost": 5, "Plan Rows": 0,
                "Plans": [{"Node Type": "Seq Scan", "Relation Name": "t", "Alias": "t",
                           "Total Cost": 5, "Plan Rows": 10}]}}]"#,
            PlanKind::Estimated,
        )
        .unwrap();
        assert!(plan.writes);
        assert_eq!(&*plan.steps[0].operation, "Delete");
        assert_eq!(plan.steps[0].target.as_deref(), Some("on t"));
        assert!(!read(ANALYZED, PlanKind::Analyzed).unwrap().writes);
    }

    #[test]
    fn steps_under_a_gather_share_their_loops_between_processes() {
        let plan = read(
            r#"[{"Plan": {"Node Type": "Gather", "Total Cost": 10, "Plan Rows": 30,
                "Actual Total Time": 40.0, "Actual Rows": 30, "Actual Loops": 1,
                "Workers Planned": 2, "Workers Launched": 2,
                "Plans": [{"Node Type": "Seq Scan", "Relation Name": "t", "Total Cost": 9,
                           "Plan Rows": 10, "Actual Total Time": 38.0,
                           "Actual Rows": 10, "Actual Loops": 3}]}}]"#,
            PlanKind::Analyzed,
        )
        .unwrap();
        let scan = plan.steps[1].actual.unwrap();
        assert!((scan.processes - 3.0).abs() < f64::EPSILON);
        assert!((scan.all_ms() - 38.0).abs() < 1e-9);
        assert!((scan.all_rows().unwrap() - 30.0).abs() < 1e-9);
        assert!((plan.self_ms(0).unwrap() - 2.0).abs() < 1e-9);
        assert!((plan.steps[0].actual.unwrap().processes - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn an_aggregate_is_named_by_its_strategy() {
        let plan = read(
            r#"[{"Plan": {"Node Type": "Aggregate", "Strategy": "Hashed", "Total Cost": 1, "Plan Rows": 3}}]"#,
            PlanKind::Estimated,
        )
        .unwrap();
        assert_eq!(&*plan.steps[0].operation, "HashAggregate");
        assert_eq!(plan.steps[0].actual, None);
    }
}
