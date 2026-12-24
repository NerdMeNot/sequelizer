//! What a plan's scans look for: each condition PostgreSQL writes on a
//! step that reads a table, taken apart into the column and what it is
//! held against. The text is the server's own deparse (`EXPLAIN
//! (VERBOSE)`), always in the same form: every column after its table's
//! alias, every comparison in parentheses. What isn't in a form known here
//! is left out: a condition not understood is never guessed at.

use sequelizer_engine::optimise::{Bound, Hidden, Scan, Side, Sorted};

use super::{Builder, nodes};
use crate::Result;

/// A plan as far as Optimise needs it.
pub(crate) struct Looked {
    /// The whole plan's cost.
    pub cost: f64,
    pub writes: bool,
    pub execution_ms: Option<f64>,
    pub scans: Vec<Scan>,
    /// The indexes it uses.
    pub indexes: Vec<Box<str>>,
}

/// Reads `document`. `stored_as_text` says whether a column is of a type
/// the server compares as text without changing it (`varchar`): the cast
/// it writes there hides nothing from an index.
pub(crate) fn read(
    document: &str,
    stored_as_text: impl Fn(&str, &str, &str) -> bool,
) -> Result<Looked> {
    let read = nodes(document)?;
    let builders = &read.builders;
    let scans = builders
        .iter()
        .enumerate()
        .filter_map(|(at, step)| scan(builders, at, step, &stored_as_text))
        .collect();
    Ok(Looked {
        cost: builders.first().map_or(0., |top| top.cost),
        writes: builders.iter().any(|b| b.operation.is_some()),
        execution_ms: read.execution_ms,
        scans,
        indexes: builders.iter().filter_map(|b| b.index.clone()).collect(),
    })
}

fn scan(
    builders: &[Builder],
    at: usize,
    step: &Builder,
    stored_as_text: impl Fn(&str, &str, &str) -> bool,
) -> Option<Scan> {
    let table = step.relation.as_deref()?;
    let schema = step.schema.as_deref()?;
    let alias = step.alias.as_deref().unwrap_or(table);
    let mut scan = Scan {
        schema: schema.into(),
        table: table.into(),
        whole: match step.node_type.as_deref() {
            Some("Seq Scan") => true,
            // Read from end to end for its order, not to go to a row.
            Some("Index Scan" | "Index Only Scan") => step.detail("Index Cond").is_none(),
            _ => false,
        },
        cost: step.cost,
        kept: step.estimated_rows,
        times: times(builders, at),
        order: order(builders, at, alias),
        through: step.index.clone(), // the scan outlives the plan
        backward: step.backward,
        ..Scan::default()
    };
    for conditions in ["Filter", "Index Cond"] {
        for part in step.detail(conditions).map_or_default(parts) {
            match compared(part, alias, |column| stored_as_text(schema, table, column)) {
                Some(Compared::Plain(bound)) if bound.side == Side::Equal => {
                    scan.equals.push(bound);
                }
                Some(Compared::Plain(bound)) => scan.ranges.push(bound),
                Some(Compared::Inside(hidden)) => scan.hidden.push(hidden),
                None => {}
            }
        }
    }
    Some(scan)
}

/// The steps above `at`, nearest first.
fn above(builders: &[Builder], at: usize) -> impl Iterator<Item = &Builder> {
    let mut depth = builders.get(at).map_or(0, |b| b.depth);
    builders
        .get(..at)
        .unwrap_or_default()
        .iter()
        .rev()
        .filter(move |b| {
            let parent = b.depth < depth;
            if parent {
                depth = b.depth;
            }
            parent
        })
}

/// How often the plan runs the step: what is under a subplan runs again
/// for every row of the step it belongs to.
fn times(builders: &[Builder], at: usize) -> f64 {
    let own = builders.get(at);
    let mut under = own.is_some_and(Builder::is_subplan);
    for step in above(builders, at) {
        if under {
            return step.estimated_rows.max(1.);
        }
        under = step.is_subplan();
    }
    1.
}

/// How the step's rows are sorted, if that is the next thing done with
/// them.
fn order(builders: &[Builder], at: usize, alias: &str) -> Vec<Sorted> {
    let next = above(builders, at)
        .find(|b| !matches!(b.node_type.as_deref(), Some("Gather" | "Gather Merge")));
    let keys = next
        .filter(|b| b.node_type.as_deref() == Some("Sort"))
        .and_then(|b| b.detail("Sort Key"));
    let mut sorted = Vec::new();
    for key in keys.map_or_default(|keys| split(keys, ", ")) {
        let key = key
            .trim_end_matches(" NULLS LAST")
            .trim_end_matches(" NULLS FIRST");
        let (name, descending) = match key.strip_suffix(" DESC") {
            Some(name) => (name, true),
            None => (key, false),
        };
        // An index gives the order only up to the first key it lacks.
        let Some(column) = column(name, alias) else {
            break;
        };
        sorted.push(Sorted {
            column: column.into(),
            descending,
        });
    }
    sorted
}

impl Builder {
    /// It answers a subquery asked for each row.
    fn is_subplan(&self) -> bool {
        self.subplan
            .as_deref()
            .is_some_and(|name| name.starts_with("SubPlan"))
    }
}

enum Compared {
    Plain(Bound),
    Inside(Hidden),
}

/// `text` split at each `by` outside parentheses and quotes.
fn split<'t>(text: &'t str, by: &str) -> Vec<&'t str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0_usize, 0);
    let mut quoted: Option<char> = None;
    for (at, c) in text.char_indices() {
        if let Some(quote) = quoted {
            // A doubled quote closes and opens again.
            if c == quote {
                quoted = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quoted = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && at >= start && text.get(at..).is_some_and(|rest| rest.starts_with(by)) {
            parts.extend(text.get(start..at));
            start = at + by.len();
        }
    }
    parts.extend(text.get(start..));
    parts
}

/// Without the parentheses around all of it.
fn bare(mut text: &str) -> &str {
    loop {
        text = text.trim();
        let Some(inside) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else {
            return text;
        };
        // `(a) = (b)` has none around all of it.
        let mut depth = 0_i32;
        let mut quoted: Option<char> = None;
        let whole = inside.chars().all(|c| {
            match (quoted, c) {
                (Some(quote), c) if c == quote => quoted = None,
                (None, '\'' | '"') => quoted = Some(c),
                (None, '(') => depth += 1,
                (None, ')') => depth -= 1,
                _ => {}
            }
            depth >= 0
        });
        if !whole {
            return text;
        }
        text = inside;
    }
}

/// The conditions that must all hold.
fn parts(conditions: &str) -> Vec<&str> {
    // A quote left open is nothing the server writes.
    if conditions.matches('\'').count() % 2 == 1 {
        return Vec::new();
    }
    split(bare(conditions), " AND ")
        .into_iter()
        .map(bare)
        .collect()
}

/// A column of `alias` and nothing else: `o.placed_at`, `"O"."At"`.
fn column(text: &str, alias: &str) -> Option<String> {
    let text = bare(text);
    let [table, column] = split(text, ".")[..] else {
        return None;
    };
    (name(table)? == alias).then(|| name(column)).flatten()
}

/// A name as it is, from how it is written.
fn name(written: &str) -> Option<String> {
    if let Some(quoted) = written.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        return Some(quoted.replace("\"\"", "\""));
    }
    let plain = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let starts = written.starts_with(|c: char| c.is_alphabetic() || c == '_');
    (starts && written.chars().all(plain)).then(|| written.to_owned())
}

/// Where `alias` names a column in `text`, outside quotes.
fn mentions(text: &str, alias: &str) -> bool {
    !without(text, alias).1.is_empty()
}

/// `text` without the alias before each of its columns, and those
/// columns.
fn without(text: &str, alias: &str) -> (String, Vec<String>) {
    let plain = format!("{alias}.");
    let quoted = format!("\"{}\".", alias.replace('"', "\"\""));
    let mut shown = String::with_capacity(text.len());
    let mut columns: Vec<String> = Vec::new();
    let mut rest = text;
    let mut in_value = false;
    while let Some(c) = rest.chars().next() {
        if c == '\'' {
            in_value = !in_value;
        }
        let after_word = shown
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '"'));
        let named = [&plain, &quoted]
            .into_iter()
            .filter(|_| !in_value && !after_word)
            .find_map(|prefix| rest.strip_prefix(prefix.as_str()));
        if let Some(after) = named {
            let end = if after.starts_with('"') {
                after.get(1..).and_then(|t| t.find('"')).map(|end| end + 2)
            } else {
                after.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
            };
            let (written, left) = after.split_at(end.unwrap_or(after.len()));
            if let Some(column) = name(written)
                && !columns.contains(&column)
            {
                columns.push(column);
            }
            shown.push_str(written);
            rest = left;
        } else {
            shown.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        }
    }
    (shown, columns)
}

/// The parameter that is all of `text`, whatever it is cast to.
fn parameter(text: &str) -> Option<u32> {
    let text = bare(text);
    let text = split(text, "::").first().map_or(text, |first| bare(first));
    text.strip_prefix('$')?.parse().ok()
}

/// One comparison between a column of `alias` and something that isn't
/// one.
fn compared(
    condition: &str,
    alias: &str,
    stored_as_text: impl Fn(&str) -> bool,
) -> Option<Compared> {
    // Either of two things is nothing an index can go straight to.
    if split(condition, " OR ").len() > 1 {
        return None;
    }
    let (left, side, right) = [
        (" = ", Side::Equal),
        (" >= ", Side::From),
        (" <= ", Side::To),
        (" > ", Side::From),
        (" < ", Side::To),
    ]
    .into_iter()
    .find_map(|(operator, side)| match split(condition, operator)[..] {
        [left, right] => Some((left, side, right)),
        _ => None,
    })?;
    let (ours, value, side) = match (mentions(left, alias), mentions(right, alias)) {
        (true, false) => (left, right, side),
        (false, true) => (
            right,
            left,
            match side {
                Side::Equal => Side::Equal,
                Side::From => Side::To,
                Side::To => Side::From,
            },
        ),
        _ => return None,
    };
    let bound = |column: String| {
        Compared::Plain(Bound {
            column: column.into(),
            parameter: parameter(value),
            side,
        })
    };
    if let Some(column) = column(ours, alias) {
        return Some(bound(column));
    }
    // `(status)::text`, where status is a varchar.
    if let [inside, "text" | "bpchar"] = split(bare(ours), "::")[..]
        && let Some(column) = column(inside, alias)
        && stored_as_text(&column)
    {
        return Some(bound(column));
    }
    let (expression, columns) = without(bare(ours), alias);
    match &columns[..] {
        [column] => Some(Compared::Inside(Hidden {
            column: column.as_str().into(),
            expression: expression.into(),
            parameter: (side == Side::Equal).then(|| parameter(value)).flatten(),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(condition: &str) -> Vec<String> {
        parts(condition)
            .into_iter()
            .map(|part| match compared(part, "o", |c| c == "status") {
                Some(Compared::Plain(b)) => {
                    format!("{} {:?} {:?}", b.column, b.side, b.parameter)
                }
                Some(Compared::Inside(h)) => {
                    format!("{} in {} {:?}", h.column, h.expression, h.parameter)
                }
                None => "?".to_owned(),
            })
            .collect()
    }

    #[test]
    fn conditions_are_taken_apart_as_the_server_writes_them() {
        assert_eq!(said("(o.customer_id = $1)"), ["customer_id Equal Some(1)"]);
        assert_eq!(
            said(
                "((o.placed_at >= $3) AND (o.placed_at < $4) AND ((o.status)::text = $1) \
                 AND ((o.placed_at)::date = $2))"
            ),
            [
                "placed_at From Some(3)",
                "placed_at To Some(4)",
                "status Equal Some(1)",
                "placed_at in (placed_at)::date Some(2)",
            ]
        );
        assert_eq!(
            said("(to_char(o.placed_at, 'YYYY-MM'::text) = ($1)::text)"),
            ["placed_at in to_char(placed_at, 'YYYY-MM'::text) Some(1)"]
        );
        assert_eq!(said("(o.id = ANY ($1))"), ["id Equal None"]);
        // The other way round, and against another table.
        assert_eq!(said("($1 >= o.total)"), ["total To Some(1)"]);
        assert_eq!(said("(o.customer_id = c.id)"), ["customer_id Equal None"]);
    }

    #[test]
    fn what_is_not_understood_is_left_out() {
        for condition in [
            "((o.a = $1) OR (o.b = $2))",
            "(o.a = o.b)",
            "(o.deleted_at IS NULL)",
            "(o.name ~~ $1)",
            "(foo.a = $1)",
            "((o.a + o.b) = $1)",
            "",
            "(((",
            "(o.a = 'x''y AND (o.b = $1)",
        ] {
            assert!(
                said(condition).iter().all(|part| part == "?"),
                "{condition}: {:?}",
                said(condition)
            );
        }
    }

    #[test]
    fn quotes_and_names_that_only_look_alike_are_told_apart() {
        assert_eq!(
            said("((o.\"Odd \"\"Name\"\"\" = $1) AND (o.note = 'a AND (b = c'::text))"),
            ["Odd \"Name\" Equal Some(1)", "note Equal None"]
        );
        // `foo.` ends in the alias, and isn't it; nor is one in a value.
        assert_eq!(
            without("lower(foo.a) || 'o.b'", "o").1,
            Vec::<String>::new()
        );
        assert_eq!(parameter("($12)::bigint"), Some(12));
        assert_eq!(parameter("($1 + 1)"), None);
    }

    /// Two scans: one sorted right after, one asked again for every row.
    const PLAN: &str = r#"[{"Plan": {"Node Type": "Sort", "Sort Key": ["o.placed_at DESC", "o.id"],
      "Total Cost": 900.5, "Plan Rows": 13, "Plans": [
      {"Node Type": "Seq Scan", "Schema": "sales", "Relation Name": "orders", "Alias": "o",
       "Total Cost": 850, "Plan Rows": 13, "Filter": "(o.customer_id = $1)", "Plans": [
       {"Node Type": "Seq Scan", "Subplan Name": "SubPlan 1", "Schema": "sales",
        "Relation Name": "refunds", "Alias": "r", "Total Cost": 40, "Plan Rows": 1,
        "Filter": "(r.order_id = o.id)"}]}]}}]"#;

    #[test]
    fn scans_know_their_order_and_how_often_they_run() {
        let read = read(PLAN, |_, _, _| false).unwrap();
        assert!((read.cost - 900.5).abs() < 1e-9);
        assert!(!read.writes);
        let [orders, refunds] = &read.scans[..] else {
            panic!("{:?}", read.scans);
        };
        assert!(orders.whole);
        assert_eq!(orders.order.len(), 2);
        assert!(orders.order[0].descending && !orders.order[1].descending);
        assert!((orders.times - 1.).abs() < 1e-9);
        assert!((refunds.times - 13.).abs() < 1e-9);
        assert_eq!(&*refunds.equals[0].column, "order_id");
        assert_eq!(refunds.order, []);
        assert!(super::read("[]", |_, _, _| false).is_err());
    }
}
