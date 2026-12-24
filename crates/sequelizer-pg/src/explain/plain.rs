//! A step in plain words: "Read orders", "by status". The server's own
//! words for it stay in the step beside these.

use sequelizer_engine::plan::Plain;

use super::Builder;

impl Builder {
    /// The step in plain words; `joined` is the table a join brings in,
    /// where it is one table.
    pub(super) fn plain(&self, joined: Option<&str>) -> Plain {
        let node = self.node_type.as_deref().unwrap_or("Step");
        let on = self.reads();
        if let Some(operation) = self.operation.as_deref() {
            return writes(operation, on.unwrap_or("the table"));
        }
        let reads = |how: Option<String>| {
            let name = on.unwrap_or("rows");
            said(format!("Read {name}"), format!("reading {name}"), how)
        };
        match node {
            "Seq Scan" | "Sample Scan" => reads(Some(self.kept("every row"))),
            "Index Scan" | "Index Only Scan" => {
                let index = self.index.as_deref().unwrap_or("its index");
                reads(Some(match self.detail("Index Cond") {
                    Some(cond) => format!("by index {index}, where {}", bare(cond)),
                    None => self.kept(&format!("in the order of index {index}")),
                }))
            }
            "Bitmap Heap Scan" => reads(Some(self.kept("the rows its index found"))),
            "Bitmap Index Scan" => {
                let index = self.index.as_deref().unwrap_or("an index");
                said(
                    format!("Look in {index}"),
                    format!("looking in {index}"),
                    self.detail("Index Cond")
                        .map(|cond| format!("where {}", bare(cond))),
                )
            }
            "BitmapAnd" | "BitmapOr" => just("Combine the indexes", "combining the indexes"),
            "CTE Scan"
            | "WorkTable Scan"
            | "Subquery Scan"
            | "Foreign Scan"
            | "Named Tuplestore Scan"
            | "Tid Scan"
            | "Tid Range Scan" => reads(self.detail("Filter").map(|_| self.kept("every row"))),
            "Function Scan" | "Table Function Scan" => {
                let name = on.unwrap_or("a function");
                said(format!("Call {name}"), format!("calling {name}"), None)
            }
            "Values Scan" => just("Read the values given", "reading the values given"),
            "Sort" | "Incremental Sort" => {
                // Written to disk is what makes a sort slow.
                let disk = self
                    .detail("Sort Method")
                    .is_some_and(|method| method.contains("external"));
                let by = self
                    .detail("Sort Key")
                    .map(|key| format!("by {}", order(key)));
                let how = match (by, disk) {
                    (Some(by), true) => Some(format!("{by}, too big for memory so on disk")),
                    (by, _) => by,
                };
                said("Sort".into(), "sorting".into(), how)
            }
            "Aggregate" | "Group" => match self.detail("Group Key") {
                Some(key) => said(
                    "Group".into(),
                    "grouping".into(),
                    Some(format!("by {}", bare(key))),
                ),
                None => just("Add up", "adding up"),
            },
            "Hash Join" | "Merge Join" | "Nested Loop" => {
                let cond = ["Hash Cond", "Merge Cond", "Join Filter"]
                    .into_iter()
                    .find_map(|name| self.detail(name))
                    .map(|cond| format!("where {}", bare(cond)));
                match joined {
                    Some(table) => said(format!("Join {table}"), format!("joining {table}"), cond),
                    None => said("Join".into(), "joining".into(), cond),
                }
            }
            "Hash" => just("Make a lookup", "making a lookup"),
            "Materialize" | "Memoize" => just("Keep for later", "keeping rows for later"),
            "Limit" => just("Stop at the limit", "stopping at the limit"),
            "Unique" => just("Drop repeats", "dropping repeats"),
            "WindowAgg" => just("Work out windows", "working out windows"),
            "Append" | "Merge Append" => just("Put together", "putting the parts together"),
            "SetOp" => just("Compare the two sets", "comparing the two sets"),
            "LockRows" => just("Lock the rows", "locking the rows"),
            "Result" | "ProjectSet" => just("Work out the row", "working out the row"),
            "Gather" | "Gather Merge" => {
                let workers = self
                    .detail("Workers Launched")
                    .or_else(|| self.detail("Workers Planned"))
                    .map(|n| format!("workers: {n}"));
                said(
                    "Gather from workers".into(),
                    "gathering from workers".into(),
                    workers,
                )
            }
            // A step newer than this build keeps the server's name for it.
            other => said(other.to_owned(), format!("the {other} step"), None),
        }
    }

    /// What it reads, by the name the person would know.
    pub(super) fn reads(&self) -> Option<&str> {
        self.relation
            .as_deref()
            .or(self.function.as_deref())
            .or(self.cte.as_deref())
            .or(self.alias.as_deref())
    }

    /// `how`, with the condition its rows are held to.
    fn kept(&self, how: &str) -> String {
        match self.detail("Filter") {
            Some(filter) => format!("{how}, keeping {}", bare(filter)),
            None => how.to_owned(),
        }
    }
}

fn said(does: String, doing: String, how: Option<String>) -> Plain {
    Plain {
        does: does.into(),
        doing: doing.into(),
        how: how.map(Into::into),
    }
}

fn just(does: &str, doing: &str) -> Plain {
    said(does.to_owned(), doing.to_owned(), None)
}

fn writes(operation: &str, table: &str) -> Plain {
    let (does, doing) = match operation {
        "Insert" => ("Insert into", "inserting into"),
        "Update" => ("Update", "updating"),
        "Delete" => ("Delete from", "deleting from"),
        _ => ("Merge into", "merging into"),
    };
    said(format!("{does} {table}"), format!("{doing} {table}"), None)
}

/// A condition or key without what the server wraps it in: one pair of
/// brackets around the whole, and the types it writes after plain text.
fn bare(expression: &str) -> String {
    let inside = expression
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .filter(|inside| closes(inside))
        .unwrap_or(expression);
    [
        "::text",
        "::character varying",
        "::bpchar",
        "::timestamp with time zone",
        "::timestamp without time zone",
        "::date",
    ]
    .into_iter()
    .fold(inside.to_owned(), |text, cast| {
        text.replace(&format!("'{cast}"), "'")
    })
}

/// What rows are sorted by. Several keys stay as the server lists them.
fn order(key: &str) -> String {
    match key.strip_suffix(" DESC") {
        Some(one) if !one.contains(", ") => format!("{}, highest first", bare(one)),
        _ => bare(key),
    }
}

/// Whether every bracket in it opens before it closes. Brackets inside
/// quoted text can mislead it only into leaving the outer pair on, or
/// off where they matched: nothing but looks depends on it.
fn closes(text: &str) -> bool {
    text.chars()
        .try_fold(0_usize, |open, c| match c {
            '(' => Some(open + 1),
            ')' => open.checked_sub(1),
            _ => Some(open),
        })
        .is_some_and(|open| open == 0)
}

#[cfg(test)]
mod tests {
    use super::{bare, order};

    #[test]
    fn a_condition_loses_only_what_the_server_wrapped_it_in() {
        assert_eq!(bare("(c.id = o.customer_id)"), "c.id = o.customer_id");
        assert_eq!(bare("((a = 1) AND (b = 2))"), "(a = 1) AND (b = 2)");
        assert_eq!(bare("(a = 1) OR (b = 2)"), "(a = 1) OR (b = 2)");
        assert_eq!(bare("(status = 'paid'::text)"), "status = 'paid'");
        assert_eq!(order("(count(*)) DESC"), "count(*), highest first");
        assert_eq!(order("a DESC, b DESC"), "a DESC, b DESC");
        assert_eq!(bare("o.id::text"), "o.id::text");
    }
}
