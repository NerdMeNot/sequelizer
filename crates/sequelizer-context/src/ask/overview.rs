//! An overview of one table, laid out by code: how many rows and over what
//! time, rows a month, its main breakdowns, how often each column is
//! empty, and what it joins. This module decides what to read and reads
//! the answers back; the driver writes the SQL and the app runs it through
//! the AI's read-only session. The model, where AI privacy sends rows,
//! only adds a few sentences on what stands out.

use std::fmt::Write as _;

use super::text::words;
use crate::facts::{Facts, holds_number};
use crate::{Catalog, Column, Name, Table};

/// Words that ask for an overview rather than a figure.
const CUES: &[&str] = &[
    "overview",
    "describe",
    "description",
    "profile",
    "summary",
    "summarise",
    "summarize",
    "tell me about",
    "what is in",
    "what's in",
    "whats in",
    "walk me through",
    "look like",
    "explain the",
];

/// Words in a column's name that make it a breakdown worth showing, most
/// telling first.
const GROUPS: &[&str] = &[
    "status", "state", "type", "kind", "category", "channel", "country", "region", "currency",
    "source", "plan", "tier", "method", "stage", "segment", "market", "platform", "language",
];

/// Words in a time column's name that say when a row happened, most
/// telling first; `updated` and `deleted` say something else.
const WHEN: &[&str] = &[
    "placed", "created", "ordered", "occurred", "happened", "inserted", "started", "date", "time",
    "at",
];

/// Words in a column's name that say it is about a person, kept out even
/// without a `[pii]` comment.
const PERSONAL: &[&str] = &[
    "email", "phone", "mobile", "name", "address", "street", "postcode", "zip", "ip", "password",
    "token", "secret", "ssn", "birth", "dob", "iban", "card",
];

/// What the model is told, to say what stands out in an overview the
/// code has laid out: the figures are already shown, so it adds only what
/// they mean.
pub const OVERVIEW_RULES: &str = "\
You are given an overview of one database table, read by code: its rows, the time they span, \
rows a month, its main breakdowns and the columns often left empty. The person already sees \
these figures. In at most three short sentences, plain text, say what stands out: \
the headline first (growth or decline, a value that dominates, a recent change), \
then one caveat worth knowing (a sample, a gap, a month not yet over). \
Never list the figures again, never use a table or headings, never guess at causes.";

/// The most breakdowns shown, and the most values in each.
pub const GROUPS_SHOWN: usize = 3;
pub const VALUES_SHOWN: usize = 6;
/// The most months of rows shown.
pub const MONTHS_SHOWN: u16 = 24;
/// Above this many rows (by the catalog's estimate) the reads use a sample.
const SAMPLE_ABOVE: u64 = 2_000_000;

/// Words that say nothing more is asked than an overview.
const FILLERS: &[&str] = &[
    "a", "about", "all", "an", "and", "at", "brief", "can", "contain", "contains", "could", "data",
    "do", "does", "for", "full", "get", "give", "have", "i", "in", "inside", "is", "it", "its",
    "like", "look", "looks", "me", "need", "of", "on", "please", "quick", "rows", "s", "see",
    "short", "show", "table", "tables", "that", "the", "this", "through", "to", "us", "view",
    "want", "what", "whats", "with", "would", "you", "your",
];

/// The table a question asks an overview of: it uses an overview's words,
/// names exactly one table and asks for nothing else. "Profile the heroes
/// whose score is…" is a question for figures.
#[must_use]
pub fn asks_overview<'c>(question: &str, catalog: &'c Catalog) -> Option<&'c Table> {
    let lower = question.to_lowercase();
    if !CUES.iter().any(|cue| lower.contains(cue)) {
        return None;
    }
    let said = words(question);
    let named: Vec<&Table> = catalog
        .tables()
        .iter()
        .filter(|table| {
            let name = words(&table.name.table.replace('_', " "));
            !name.is_empty() && name.iter().all(|w| said.contains(w))
        })
        .collect();
    // The longest name wins where one holds another (orders, order_events).
    let longest = named.iter().map(|t| t.name.table.len()).max()?;
    let mut best = named.into_iter().filter(|t| t.name.table.len() == longest);
    let table = best.next()?;
    let name = words(&table.name.table.replace('_', " "));
    let schema = words(&table.name.schema.replace('_', " "));
    let cued = |word: &String| CUES.iter().any(|cue| cue.split(' ').any(|c| c == word));
    let only = said.iter().all(|word| {
        cued(word) || FILLERS.contains(&&**word) || name.contains(word) || schema.contains(word)
    });
    (only && best.next().is_none()).then_some(table)
}

/// The percentage of a large table that is read; `None` for all of one
/// that isn't.
pub(crate) fn sample(table: &Table) -> Option<u8> {
    table
        .row_estimate
        .filter(|rows| *rows > SAMPLE_ABOVE)
        .map(|rows| {
            let share = SAMPLE_ABOVE.saturating_mul(100) / rows.max(1);
            u8::try_from(share.clamp(1, 100)).unwrap_or(1)
        })
}

/// What to read for a table's overview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan<'t> {
    pub table: &'t Table,
    /// When a row happened.
    pub time: Option<&'t Column>,
    /// The columns broken down by value.
    pub groups: Vec<&'t Column>,
    /// The columns whose empty share is counted.
    pub counted: Vec<&'t Column>,
    /// The share of the table read, in percent, when it is large.
    pub sample: Option<u8>,
}

/// What to read for `table`, leaving out what is personal or not to be
/// used.
#[must_use]
pub fn plan<'t>(table: &'t Table, facts: Option<&Facts>) -> Plan<'t> {
    let usable: Vec<&Column> = table
        .columns
        .iter()
        .filter(|c| !personal(c, facts))
        .collect();
    let time = usable
        .iter()
        .filter(|c| is_time(c) && !said_by(c, &["updated", "deleted", "modified"]))
        .min_by_key(|c| rank(c, WHEN))
        .copied();
    let mut groups: Vec<&Column> = usable
        .iter()
        .filter(|c| is_category(c) && (rank(c, GROUPS) < GROUPS.len() || coded(c, facts)))
        .copied()
        .collect();
    groups.sort_by_key(|c| rank(c, GROUPS));
    groups.truncate(GROUPS_SHOWN);
    Plan {
        table,
        time,
        groups,
        counted: usable,
        sample: sample(table),
    }
}

/// Words of a text no two rows need share: nothing to tell them apart by.
const PROSE: &[&str] = &[
    "description",
    "note",
    "notes",
    "comment",
    "comments",
    "message",
    "body",
    "content",
    "url",
    "path",
    "file",
    "title",
    "subject",
    "id",
    "uuid",
    "key",
    "hash",
    "slug",
    "reference",
    "ref",
    "number",
];

/// The columns that sort `table`'s rows into kinds, the most telling first:
/// none that is personal, or prose.
#[must_use]
pub fn kinds<'t>(table: &'t Table, facts: Option<&Facts>) -> Vec<&'t Column> {
    let mut kinds: Vec<&Column> = table
        .columns
        .iter()
        .filter(|c| is_category(c) && !personal(c, facts) && !said_by(c, PROSE))
        .collect();
    kinds.sort_by_key(|c| (!coded(c, facts), rank(c, GROUPS)));
    kinds
}

/// Whether `column` is marked personal, or sounds it.
pub(super) fn personal(column: &Column, facts: Option<&Facts>) -> bool {
    marked(column, facts) || said_by(column, PERSONAL)
}

/// Whether `column` is marked personal, in its comment or in Meaning.
pub(super) fn marked(column: &Column, facts: Option<&Facts>) -> bool {
    let commented = column
        .comment
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().contains("[pii]"));
    let said = facts
        .and_then(|f| f.column(&column.name))
        .is_some_and(|c| c.personal || c.avoid);
    commented || said
}

fn said_by(column: &Column, list: &[&str]) -> bool {
    let name = words(&column.name.replace('_', " "));
    name.iter().any(|w| list.contains(&w.as_str()))
}

fn rank(column: &Column, list: &[&str]) -> usize {
    let name = words(&column.name.replace('_', " "));
    list.iter()
        .position(|word| name.iter().any(|w| w == word))
        .unwrap_or(list.len())
}

fn coded(column: &Column, facts: Option<&Facts>) -> bool {
    facts
        .and_then(|f| f.column(&column.name))
        .is_some_and(|c| !c.codes.is_empty())
}

fn is_time(column: &Column) -> bool {
    let t = column.type_name.to_ascii_lowercase();
    t.starts_with("timestamp") || t == "date" || t == "datetime"
}

fn is_category(column: &Column) -> bool {
    let t = column.type_name.to_ascii_lowercase();
    let texty =
        t == "text" || t.starts_with("character") || t.starts_with("varchar") || t == "boolean";
    // An enum's type is its own name: neither a number, a time nor a known kind.
    let enum_like = !holds_number(&t)
        && !is_time(column)
        && ![
            "json",
            "bytea",
            "uuid",
            "text",
            "boolean",
            "inet",
            "interval",
            "blob",
            "struct",
            "map",
            "union",
            "bit",
            "time",
            "tsvector",
            "xml",
            "geometry",
            "geography",
        ]
        .iter()
        .any(|k| t.starts_with(k))
        && !t.ends_with("[]")
        && !t.starts_with("character");
    (texty || enum_like) && !column.name.ends_with("_id") && &*column.name != "id"
}

/// An overview, as read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub table: Option<Name>,
    /// Rows counted (in the sample, when there is one).
    pub rows: Option<u64>,
    /// The share read, in percent.
    pub sample: Option<u8>,
    /// The time column, its first and last.
    pub time: Option<(Box<str>, Box<str>, Box<str>)>,
    /// Rows a month, oldest first: `2026-11` and its count.
    pub months: Vec<(Box<str>, u64)>,
    /// Each breakdown: its column and its values with their counts, most
    /// first, and whether there are more values.
    pub groups: Vec<Group>,
    /// Each counted column's share of empty rows, 0 to 1.
    pub empty: Vec<(Box<str>, f32)>,
}

/// One breakdown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Group {
    pub column: Box<str>,
    pub values: Vec<(Box<str>, u64)>,
    pub more: bool,
}

impl Overview {
    /// Reads the counts row: `rows`, a count for each counted column, in
    /// order, then the time column's first and last.
    pub fn read_counts(&mut self, plan: &Plan<'_>, row: &[Option<&str>]) {
        let number = |at: usize| {
            row.get(at)
                .copied()
                .flatten()
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let rows = number(0);
        self.rows = rows;
        self.sample = plan.sample;
        self.table = Some(plan.table.name.clone());
        if let Some(rows) = rows.filter(|r| *r > 0) {
            self.empty = plan
                .counted
                .iter()
                .enumerate()
                .filter_map(|(at, column)| {
                    let filled = number(at + 1)?;
                    let empty = rows.saturating_sub(filled);
                    Some((column.name.clone(), share(empty, rows)))
                })
                .collect();
        }
        let after = plan.counted.len() + 1;
        if let (Some(time), Some(Some(first)), Some(Some(last))) =
            (plan.time, row.get(after), row.get(after + 1))
        {
            self.time = Some((time.name.clone(), (*first).into(), (*last).into()));
        }
    }

    /// Reads the months: a month and its count a row, newest first as
    /// read; kept oldest first.
    pub fn read_months(&mut self, rows: &[(Option<&str>, Option<&str>)]) {
        let mut months: Vec<(Box<str>, u64)> = rows
            .iter()
            .filter_map(|(month, count)| {
                Some(((*month)?.into(), (*count)?.trim().parse::<u64>().ok()?))
            })
            .collect();
        months.reverse();
        self.months = months;
    }

    /// Reads one breakdown: a value and its count a row, most first; one
    /// more than shown is read, to know there are more.
    pub fn read_group(&mut self, column: &str, rows: &[(Option<&str>, Option<&str>)]) {
        let mut values: Vec<(Box<str>, u64)> = rows
            .iter()
            .filter_map(|(value, count)| {
                let count = (*count)?.trim().parse::<u64>().ok()?;
                Some((value.unwrap_or("(empty)").into(), count))
            })
            .collect();
        let more = values.len() > VALUES_SHOWN;
        values.truncate(VALUES_SHOWN);
        self.groups.push(Group {
            column: column.into(),
            values,
            more,
        });
    }

    /// What the model is told, to say what stands out. Values (a
    /// breakdown's values, the first and last times) only `with_values`:
    /// where AI privacy sends rows.
    #[must_use]
    pub fn text(&self, with_values: bool) -> String {
        let mut out = String::new();
        // Writing to a String can't fail.
        if let Some(table) = &self.table {
            writeln!(out, "Table {table}").ok();
        }
        if let Some(rows) = self.rows {
            let sampled = self
                .sample
                .map_or(String::new(), |p| format!(" (in a {p}% sample)"));
            writeln!(out, "Rows: {rows}{sampled}").ok();
        }
        if let Some((column, first, last)) = &self.time {
            if with_values {
                writeln!(out, "Rows by {column}: from {first} to {last}").ok();
            } else {
                writeln!(out, "Rows by {column}").ok();
            }
        }
        if with_values && !self.months.is_empty() {
            let months: Vec<String> = self
                .months
                .iter()
                .map(|(m, n)| format!("{m}: {n}"))
                .collect();
            writeln!(out, "Rows a month: {}", months.join(", ")).ok();
        }
        for group in &self.groups {
            if with_values {
                let values: Vec<String> = group
                    .values
                    .iter()
                    .map(|(v, n)| format!("{v} {n}"))
                    .collect();
                let more = if group.more { ", and more" } else { "" };
                writeln!(out, "By {}: {}{more}", group.column, values.join(", ")).ok();
            } else {
                writeln!(
                    out,
                    "Broken down by {} ({} values shown)",
                    group.column,
                    group.values.len()
                )
                .ok();
            }
        }
        let gaps: Vec<String> = self
            .empty
            .iter()
            .filter(|(_, s)| *s >= 0.05)
            .map(|(c, s)| format!("{c} {:.0}%", s * 100.))
            .collect();
        if !gaps.is_empty() {
            writeln!(out, "Often empty: {}", gaps.join(", ")).ok();
        }
        out
    }
}

/// `part` of `whole`, 0 to 1.
fn share(part: u64, whole: u64) -> f32 {
    // Counts far below 2^24 stay exact enough for a percentage.
    let (part, whole) = (
        f32::from(u16::try_from(part.min(whole) * 10_000 / whole.max(1)).unwrap_or(10_000)),
        10_000.,
    );
    part / whole
}

/// The tables `table` joins: those it points to and those that point to
/// it, each with the columns that join them: `customers (customer_id)`.
#[must_use]
pub fn related(table: &Table, catalog: &Catalog) -> Vec<String> {
    let out = table
        .references
        .iter()
        .map(|r| format!("{} ({})", r.target.table, r.columns.join(", ")));
    let inbound = catalog.tables().iter().flat_map(|other| {
        other
            .references
            .iter()
            .filter(|r| r.target == table.name && other.name != table.name)
            .map(move |r| format!("{} ({})", other.name.table, r.columns.join(", ")))
    });
    let mut all: Vec<String> = out.chain(inbound).collect();
    all.dedup();
    all.truncate(6);
    all
}

/// Questions worth asking next, from the table's shape alone: its money
/// by month, its main breakdown, its people, its newest rows.
#[must_use]
pub fn next_questions(plan: &Plan<'_>, catalog: &Catalog) -> Vec<String> {
    let readable = plan.table.name.table.replace('_', " ");
    let mut out = Vec::new();
    let money = plan.counted.iter().find(|c| {
        holds_number(&c.type_name)
            && !c.name.ends_with("_id")
            && ["total", "amount", "price", "revenue", "value", "cent"]
                .iter()
                .any(|w| c.name.contains(w))
    });
    if let (Some(money), Some(_)) = (money, plan.time) {
        let said = money.name.replace('_', " ");
        // A column named for its unit says nothing of what it holds.
        let what = if ["cents", "cent", "amount", "total", "value"].contains(&said.as_str()) {
            "value".to_owned()
        } else {
            said
        };
        out.push(format!("Total {what} of {readable} by month"));
    }
    if let Some(group) = plan.groups.first() {
        out.push(format!(
            "{} by {} last month",
            capital(&readable),
            group.name.replace('_', " ")
        ));
    }
    if let Some(people) = plan.table.references.iter().find_map(|r| {
        let target = catalog.get(&r.target)?;
        let name = &target.name.table;
        ["customer", "user", "client", "account", "member"]
            .iter()
            .any(|w| name.contains(w))
            .then_some(name)
    }) {
        out.push(format!(
            "Which {} have the most {readable}?",
            people.replace('_', " ")
        ));
    }
    if plan.time.is_some() {
        out.push(format!("The 20 newest {readable}"));
    }
    out.truncate(3);
    out
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reference;

    fn orders() -> Table {
        Table {
            row_estimate: Some(400_000),
            references: Box::new([Reference::new(
                &["customer_id"],
                Name::new("public", "customers"),
                &["id"],
            )]),
            ..Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "bigint"),
                    Column::new("status", "text"),
                    Column::new("channel", "text"),
                    Column::new("cents", "bigint"),
                    Column::new("placed_at", "timestamp with time zone"),
                    Column::new("updated_at", "timestamp with time zone"),
                    Column::new("note", "text").with_comment("Free text [pii]"),
                    Column::new("email", "text"),
                ],
            )
        }
    }

    fn catalog() -> Catalog {
        Catalog::new(vec![
            orders(),
            Table::new(
                Name::new("public", "order_events"),
                vec![Column::new("id", "bigint")],
            ),
            Table::new(
                Name::new("public", "customers"),
                vec![Column::new("id", "bigint")],
            ),
        ])
    }

    #[test]
    fn an_overview_is_asked_of_one_table() {
        let catalog = catalog();
        let asked = |q: &str| asks_overview(q, &catalog).map(|t| &*t.name.table);
        assert_eq!(
            asked("Give me an overview of the orders table."),
            Some("orders")
        );
        assert_eq!(asked("Describe order events"), Some("order_events"));
        assert_eq!(asked("What were sales from orders last month?"), None);
        assert_eq!(asked("Give me an overview of the database"), None);
        assert_eq!(asked("What's in public.orders, please?"), Some("orders"));
        // Each was given an overview, and never its figure.
        for figures in [
            "I want to profile the orders whose total matches order 7. What is their average?",
            "How many customers have no description?",
            "I'm putting together a summary of customers. How many are adults?",
        ] {
            assert_eq!(asked(figures), None, "{figures}");
        }
    }

    #[test]
    fn the_plan_reads_what_tells_and_leaves_out_what_is_personal() {
        let table = orders();
        let plan = plan(&table, None);
        assert_eq!(plan.time.map(|c| &*c.name), Some("placed_at"));
        let groups: Vec<&str> = plan.groups.iter().map(|c| &*c.name).collect();
        assert_eq!(groups, ["status", "channel"]);
        let counted: Vec<&str> = plan.counted.iter().map(|c| &*c.name).collect();
        assert!(!counted.contains(&"note") && !counted.contains(&"email"));
        assert_eq!(plan.sample, None);
        let big = Table {
            row_estimate: Some(40_000_000),
            ..orders()
        };
        assert_eq!(super::plan(&big, None).sample, Some(5));
        let linked = Catalog::new(vec![
            orders(),
            Table {
                references: Box::new([Reference::new(
                    &["order_id"],
                    Name::new("public", "orders"),
                    &["id"],
                )]),
                ..Table::new(
                    Name::new("public", "order_events"),
                    vec![Column::new("order_id", "bigint")],
                )
            },
        ]);
        assert_eq!(
            related(&table, &linked),
            ["customers (customer_id)", "order_events (order_id)"]
        );
        let next = next_questions(&plan, &catalog());
        assert_eq!(
            next,
            [
                "Total value of orders by month",
                "Orders by status last month",
                "Which customers have the most orders?"
            ]
        );
    }

    #[test]
    fn what_is_read_is_kept_and_values_go_only_where_allowed() {
        let table = orders();
        let plan = plan(&table, None);
        let mut overview = Overview::default();
        // rows, then a count for each counted column, then first and last.
        let mut row: Vec<Option<&str>> = vec![Some("400")];
        row.extend(
            plan.counted
                .iter()
                .map(|c| Some(if &*c.name == "channel" { "300" } else { "400" })),
        );
        row.extend([Some("2024-01-03"), Some("2026-12-12")]);
        overview.read_counts(&plan, &row);
        assert_eq!(overview.rows, Some(400));
        assert!(overview.empty.contains(&("channel".into(), 0.25)));
        overview.read_months(&[(Some("2026-12"), Some("10")), (Some("2026-11"), Some("30"))]);
        assert_eq!(&*overview.months[0].0, "2026-11");
        let many: Vec<(Option<&str>, Option<&str>)> =
            (0..8).map(|_| (Some("paid"), Some("5"))).collect();
        overview.read_group("status", &many);
        assert!(overview.groups[0].more);
        assert_eq!(overview.groups[0].values.len(), VALUES_SHOWN);
        let told = overview.text(true);
        assert!(told.contains("from 2024-01-03 to 2026-12-12"));
        assert!(told.contains("By status: paid 5"));
        assert!(told.contains("Often empty: channel 25%"));
        let quiet = overview.text(false);
        assert!(
            !quiet.contains("paid") && !quiet.contains("2024-01-03") && !quiet.contains("2026-11")
        );
    }
}
