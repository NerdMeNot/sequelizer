//! Facts from their YAML ([`super::yaml`]), every value checked: a text
//! that is too long, a unit or kind that isn't one, a name given twice or
//! a field that doesn't exist is refused, saying where.

use std::fmt;

use super::yaml::{self, Node};
use super::{
    Code, ColumnFacts, Currency, DatabaseFacts, Facts, Filter, Join, Kind, LINE_CHARS, Line,
    SQL_CHARS, SchemaFacts, TERM_NAME_CHARS, Term, TestData, Time, Unit, Watch, Zone,
};
use crate::Name;

/// Why a text couldn't be read as facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    /// Where: `columns.status.means`, `watch[2].kind`; the line for a
    /// syntax error.
    pub at: Box<str>,
    pub problem: Box<str>,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.at.is_empty() {
            f.write_str(&self.problem)
        } else {
            write!(f, "{}: {}", self.at, self.problem)
        }
    }
}

impl std::error::Error for ReadError {}

fn fail<T>(at: &str, problem: impl fmt::Display) -> Result<T, ReadError> {
    Err(ReadError {
        at: at.into(),
        problem: problem.to_string().into(),
    })
}

/// One table's facts from `text`.
///
/// # Errors
/// The first thing in it that isn't a fact, and where.
pub fn read_table(text: &str) -> Result<Facts, ReadError> {
    let mut facts = Facts::default();
    for (key, value) in &top(text)? {
        let at = &**key;
        match at {
            "row" => facts.row = Some(line(at, value, LINE_CHARS)?),
            "per" => facts.per = idents(at, value)?,
            "deprecated" => facts.deprecated = Some(deprecated(at, value)?),
            "leave_out" => facts.leave_out = items(at, value, filter)?,
            "columns" => facts.columns = columns(value)?,
            "watch" => facts.watch = items(at, value, watch)?,
            "joins" => facts.joins = items(at, value, join)?,
            _ => return fail(at, "isn't a fact a table has"),
        }
    }
    Ok(facts)
}

fn deprecated(at: &str, value: &Node) -> Result<Option<Line>, ReadError> {
    Ok(match text_of(at, value)? {
        t if is_yes(t) => None,
        t => Some(line_text(at, t, LINE_CHARS)?),
    })
}

/// One table's facts from what a model wrote: a line that is too long is
/// cut, and a field that isn't a fact is left out rather than losing the
/// rest of the table with it.
///
/// # Errors
/// Where it isn't YAML at all.
pub fn read_draft(text: &str) -> Result<Facts, ReadError> {
    let mut facts = Facts::default();
    for (key, value) in top(text)? {
        let at = &*key;
        let value = &shortened(at, value);
        match at {
            "row" => facts.row = line(at, value, LINE_CHARS).ok(),
            "per" => facts.per = idents(at, value).unwrap_or_default(),
            "deprecated" => facts.deprecated = deprecated(at, value).ok(),
            "leave_out" => facts.leave_out = good_items(at, value, filter),
            "columns" => {
                facts.columns = entries(at, value)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|(name, given)| drafted_column(name, given))
                    .filter(|column| !column.is_empty())
                    .collect();
            }
            "watch" => facts.watch = good_items(at, value, watch),
            "joins" => facts.joins = good_items(at, value, join),
            _ => {}
        }
    }
    Ok(facts)
}

/// A column's facts, without the fields that aren't facts; its meaning
/// alone may stand in place of its fields.
fn drafted_column(name: &str, given: &Node) -> Option<ColumnFacts> {
    let name = ident(name, name).ok()?;
    if let Node::Scalar(means) = given {
        return Some(ColumnFacts {
            means: Line::cut(means),
            ..ColumnFacts::named(&name)
        });
    }
    let given = entries(&name, given).ok()?;
    column(&name, &name, given).ok().or_else(|| {
        let good: Vec<(Box<str>, Node)> = given
            .iter()
            .filter(|field| column(&name, &name, std::slice::from_ref(field)).is_ok())
            .cloned()
            .collect();
        column(&name, &name, &good).ok()
    })
}

/// The items of a list that can be read, the others left out.
pub(super) fn good_items<T>(
    at: &str,
    node: &Node,
    each: impl Fn(&str, &[(Box<str>, Node)]) -> Result<T, ReadError>,
) -> Vec<T> {
    let Node::List(list) = node else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| each(at, entries(at, item).ok()?).ok())
        .collect()
}

/// The fields that hold words, cut to a line where a model wrote more.
const WORDS: [&str; 11] = [
    "row",
    "deprecated",
    "means",
    "why",
    "line",
    "note",
    "about",
    "schemas",
    "codes",
    "ask",
    "say",
];

/// `node`, the value of `key`, with its words cut to fit a line and empty
/// codes left out.
pub(super) fn shortened(key: &str, node: Node) -> Node {
    match node {
        Node::Scalar(text) if WORDS.contains(&key) => {
            Node::Scalar(Line::cut(&text).map_or_else(Box::default, |line| line.as_str().into()))
        }
        Node::Scalar(text) => Node::Scalar(text),
        Node::List(items) => {
            Node::List(items.into_iter().map(|item| shortened(key, item)).collect())
        }
        // Their keys are values and names, not fields.
        Node::Map(entries) if matches!(key, "codes" | "schemas") => Node::Map(
            entries
                .into_iter()
                .map(|(name, value)| (name, shortened(key, value)))
                .filter(|(_, value)| *value != Node::Scalar(Box::default()))
                .take(MAX_CODES)
                .collect(),
        ),
        Node::Map(entries) => Node::Map(
            entries
                .into_iter()
                .map(|(name, value)| {
                    let value = shortened(&name, value);
                    (name, value)
                })
                .collect(),
        ),
    }
}

/// The database's facts from `text`.
///
/// # Errors
/// The first thing in it that isn't a fact, and where.
pub fn read_database(text: &str) -> Result<DatabaseFacts, ReadError> {
    let mut facts = DatabaseFacts::default();
    let mut stored = None;
    let mut reported = None;
    let mut money = None;
    let mut currency = None;
    for (key, value) in &top(text)? {
        let at = &**key;
        match at {
            "about" => {
                facts.about = lines(at, value, LINE_CHARS)?;
                if facts.about.len() > super::ABOUT {
                    return fail(at, format!("has more than {} lines", super::ABOUT));
                }
            }
            "time" => stored = Some(zone(at, value)?),
            "reported" => reported = Some(zone(at, value)?),
            "money" => money = Some(unit(at, value)?),
            "currency" => currency = Some(currency_of(at, value)?),
            "test_data" => facts.test_data = items(at, value, test_data)?,
            "terms" => facts.terms = items(at, value, term)?,
            "rules" => {
                facts.rules = lines(at, value, LINE_CHARS)?;
                if facts.rules.len() > super::RULES {
                    return fail(at, format!("has more than {} rules", super::RULES));
                }
            }
            "year_starts" => {
                let Some(month) = super::month_number(text_of(at, value)?) else {
                    return fail(at, "isn't a month, such as april");
                };
                facts.year_starts = Some(month);
            }
            _ => return fail(at, "isn't a fact a database has"),
        }
    }
    facts.time = match (stored, reported) {
        (Some(stored), reported) => Some(Time { stored, reported }),
        (None, Some(_)) => return fail("reported", "needs `time`, where times are stored"),
        (None, None) => None,
    };
    facts.money = match (money, currency) {
        (Some(unit), _) if !unit.is_money() => return fail("money", "isn't cents or money"),
        (Some(unit), currency) => Some((unit, currency)),
        (None, Some(_)) => return fail("currency", "needs `money`"),
        (None, None) => None,
    };
    Ok(facts)
}

/// A schema's facts from `text`.
///
/// # Errors
/// The first thing in it that isn't a fact, and where.
pub fn read_schema(text: &str) -> Result<SchemaFacts, ReadError> {
    let mut facts = SchemaFacts::default();
    for (key, value) in &top(text)? {
        let at = &**key;
        match at {
            "holds" => facts.holds = Some(line(at, value, LINE_CHARS)?),
            "leave_out" => facts.leave_out = flag(at, value)?,
            "notes" => {
                facts.notes = match value {
                    Node::Scalar(one) if one.is_empty() => Vec::new(),
                    Node::Scalar(one) => vec![line_text(at, one, LINE_CHARS)?],
                    Node::List(items) => items
                        .iter()
                        .map(|item| line(at, item, LINE_CHARS))
                        .collect::<Result<_, _>>()?,
                    Node::Map(_) => return fail(at, "expected a list of notes"),
                };
                if facts.notes.len() > super::SCHEMA_NOTES {
                    return fail(at, format!("has more than {} notes", super::SCHEMA_NOTES));
                }
            }
            _ => return fail(at, "isn't a fact a schema has"),
        }
    }
    Ok(facts)
}

/// The top map of `text`, which may start with [`super::MARK`].
pub(super) fn top(text: &str) -> Result<Vec<(Box<str>, Node)>, ReadError> {
    match yaml::parse(text) {
        Ok(Node::Map(entries)) => Ok(entries),
        Ok(_) => fail("", "expected fields, `name: value`"),
        Err(e) => fail(&format!("line {}", e.line), e.problem),
    }
}

fn is_yes(text: &str) -> bool {
    matches!(text, "yes" | "true")
}

pub(super) fn text_of<'n>(at: &str, node: &'n Node) -> Result<&'n str, ReadError> {
    match node {
        Node::Scalar(text) => Ok(text),
        _ => fail(at, "expected a text"),
    }
}

pub(super) fn line(at: &str, node: &Node, limit: usize) -> Result<Line, ReadError> {
    line_text(at, text_of(at, node)?, limit)
}

fn line_text(at: &str, text: &str, limit: usize) -> Result<Line, ReadError> {
    Line::within(text, limit).or_else(|e| fail(at, e))
}

/// SQL of one line, at most [`SQL_CHARS`].
pub(super) fn sql(at: &str, node: &Node) -> Result<Box<str>, ReadError> {
    let text = text_of(at, node)?.trim();
    if text.is_empty() {
        return fail(at, "is empty");
    }
    if text.contains(['\n', '\r', ';']) {
        return fail(at, "must be one expression on one line, with no `;`");
    }
    if text.chars().count() > SQL_CHARS {
        return fail(at, format!("is longer than {SQL_CHARS} characters"));
    }
    Ok(text.into())
}

fn flag(at: &str, node: &Node) -> Result<bool, ReadError> {
    match text_of(at, node)? {
        t if is_yes(t) => Ok(true),
        "no" | "false" => Ok(false),
        _ => fail(at, "expected yes or no"),
    }
}

/// A column or other identifier: one line, no more than 63 bytes as
/// most engines allow.
pub(super) fn ident(at: &str, text: &str) -> Result<Box<str>, ReadError> {
    let text = text.trim();
    if text.is_empty() || text.len() > 128 || text.chars().any(char::is_control) {
        return fail(at, "isn't a column's name");
    }
    Ok(text.into())
}

fn idents(at: &str, node: &Node) -> Result<Vec<Box<str>>, ReadError> {
    let list: Vec<Box<str>> = match node {
        Node::Scalar(one) if one.is_empty() => Vec::new(),
        Node::Scalar(one) => vec![ident(at, one)?],
        Node::List(items) => items
            .iter()
            .map(|item| ident(at, text_of(at, item)?))
            .collect::<Result<_, _>>()?,
        Node::Map(_) => return fail(at, "expected a list of columns"),
    };
    if list
        .iter()
        .enumerate()
        .any(|(i, a)| list.iter().skip(i + 1).any(|b| a == b))
    {
        return fail(at, "names a column twice");
    }
    Ok(list)
}

pub(super) fn entries<'n>(at: &str, node: &'n Node) -> Result<&'n [(Box<str>, Node)], ReadError> {
    match node {
        Node::Map(entries) => Ok(entries),
        Node::Scalar(text) if text.is_empty() => Ok(&[]),
        _ => fail(at, "expected fields, `name: value`"),
    }
}

fn items<T>(
    at: &str,
    node: &Node,
    each: impl Fn(&str, &[(Box<str>, Node)]) -> Result<T, ReadError>,
) -> Result<Vec<T>, ReadError> {
    let list = match node {
        Node::List(list) => list.as_slice(),
        Node::Scalar(text) if text.is_empty() => &[],
        _ => return fail(at, "expected a list, each item starting with `- `"),
    };
    list.iter()
        .enumerate()
        .map(|(i, item)| {
            let here = format!("{at}[{}]", i + 1);
            each(&here, entries(&here, item)?)
        })
        .collect()
}

/// The fields of one item, each looked up by name, refusing others.
pub(super) struct Fields<'n> {
    at: &'n str,
    entries: &'n [(Box<str>, Node)],
}

impl<'n> Fields<'n> {
    pub(super) fn new(
        at: &'n str,
        entries: &'n [(Box<str>, Node)],
        known: &[&str],
    ) -> Result<Self, ReadError> {
        if let Some((key, _)) = entries.iter().find(|(k, _)| !known.contains(&&**k)) {
            return fail(&format!("{at}.{key}"), "isn't a field here");
        }
        Ok(Self { at, entries })
    }

    pub(super) fn get(&self, key: &str) -> Option<(String, &'n Node)> {
        self.entries
            .iter()
            .find(|(k, _)| &**k == key)
            .map(|(_, v)| (format!("{}.{key}", self.at), v))
    }

    pub(super) fn need(&self, key: &str) -> Result<(String, &'n Node), ReadError> {
        self.get(key)
            .map_or_else(|| fail(self.at, format!("needs `{key}`")), Ok)
    }
}

fn filter(at: &str, entries: &[(Box<str>, Node)]) -> Result<Filter, ReadError> {
    let fields = Fields::new(at, entries, &["keep", "why"])?;
    let (k, keep) = fields.need("keep")?;
    let (w, why) = fields.need("why")?;
    Ok(Filter {
        keep: sql(&k, keep)?,
        why: line(&w, why, LINE_CHARS)?,
    })
}

fn watch(at: &str, entries: &[(Box<str>, Node)]) -> Result<Watch, ReadError> {
    let fields = Fields::new(at, entries, &["kind", "columns", "line"])?;
    let (k, kind) = fields.need("kind")?;
    let kind = text_of(&k, kind)?;
    let kind = Kind::from_key(kind).map_or_else(
        || {
            let keys: Vec<&str> = Kind::ALL.iter().map(|k| k.key()).collect();
            fail(&k, format!("isn't one of {}", keys.join(", ")))
        },
        Ok,
    )?;
    let columns = match fields.get("columns") {
        Some((c, columns)) => idents(&c, columns)?,
        None => Vec::new(),
    };
    let (l, text) = fields.need("line")?;
    Ok(Watch {
        kind,
        columns,
        line: line(&l, text, LINE_CHARS)?,
    })
}

/// `schema.table.column`, or `database.schema.table.column`.
fn target(at: &str, text: &str) -> Result<(Name, Box<str>), ReadError> {
    let parts: Vec<&str> = text.split('.').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return fail(at, "expected schema.table.column");
    }
    match parts.as_slice() {
        [schema, table, column] => Ok((Name::new(schema, table), ident(at, column)?)),
        [database, schema, table, column] => Ok((
            Name::new(schema, table).with_database(database),
            ident(at, column)?,
        )),
        _ => fail(at, "expected schema.table.column"),
    }
}

fn join(at: &str, entries: &[(Box<str>, Node)]) -> Result<Join, ReadError> {
    let fields = Fields::new(at, entries, &["column", "to", "note"])?;
    let (c, column) = fields.need("column")?;
    let (t, to) = fields.need("to")?;
    let (to, to_column) = target(&t, text_of(&t, to)?)?;
    let note = match fields.get("note") {
        Some((n, note)) => Some(line(&n, note, LINE_CHARS)?),
        None => None,
    };
    Ok(Join {
        column: ident(&c, text_of(&c, column)?)?,
        to,
        to_column,
        note,
    })
}

fn zone(at: &str, node: &Node) -> Result<Zone, ReadError> {
    Zone::new(text_of(at, node)?).map_or_else(
        || fail(at, "isn't a time zone's name, such as UTC or Europe/Berlin"),
        Ok,
    )
}

fn unit(at: &str, node: &Node) -> Result<Unit, ReadError> {
    Unit::from_key(text_of(at, node)?).map_or_else(
        || {
            let keys: Vec<&str> = Unit::ALL.iter().map(|u| u.key()).collect();
            fail(at, format!("isn't one of {}", keys.join(", ")))
        },
        Ok,
    )
}

fn currency_of(at: &str, node: &Node) -> Result<Currency, ReadError> {
    Currency::new(text_of(at, node)?).map_or_else(
        || fail(at, "isn't a three-letter currency code, such as EUR"),
        Ok,
    )
}

/// The most codes one column may list.
const MAX_CODES: usize = 40;

fn columns(node: &Node) -> Result<Vec<ColumnFacts>, ReadError> {
    let list = entries("columns", node)?;
    list.iter()
        .map(|(name, value)| {
            let at = format!("columns.{name}");
            column(&at, &ident(&at, name)?, entries(&at, value)?)
        })
        .collect()
}

fn column(at: &str, name: &str, given: &[(Box<str>, Node)]) -> Result<ColumnFacts, ReadError> {
    let fields = Fields::new(
        at,
        given,
        &[
            "means",
            "unit",
            "currency",
            "time",
            "reported",
            "codes",
            "personal",
            "avoid",
            "also_named",
        ],
    )?;
    let mut facts = ColumnFacts::named(name);
    if let Some((a, means)) = fields.get("means") {
        facts.means = Some(line(&a, means, LINE_CHARS)?);
    }
    if let Some((a, u)) = fields.get("unit") {
        facts.unit = Some(unit(&a, u)?);
    }
    if let Some((a, c)) = fields.get("currency") {
        facts.currency = Some(currency_of(&a, c)?);
    }
    let stored = fields.get("time").map(|(a, z)| zone(&a, z)).transpose()?;
    let reported = fields
        .get("reported")
        .map(|(a, z)| zone(&a, z))
        .transpose()?;
    facts.time = match (stored, reported) {
        (Some(stored), reported) => Some(Time { stored, reported }),
        (None, Some(_)) => {
            return fail(
                &format!("{at}.reported"),
                "needs `time`, where it is stored",
            );
        }
        (None, None) => None,
    };
    if let Some((a, codes)) = fields.get("codes") {
        let codes = entries(&a, codes)?;
        if codes.len() > MAX_CODES {
            return fail(&a, format!("lists more than {MAX_CODES} codes"));
        }
        facts.codes = codes
            .iter()
            .map(|(value, means)| {
                let here = format!("{a}.{value}");
                Ok(Code {
                    value: line_text(&here, value, TERM_NAME_CHARS)?.as_str().into(),
                    means: line(&here, means, LINE_CHARS)?,
                })
            })
            .collect::<Result<_, ReadError>>()?;
    }
    if let Some((a, p)) = fields.get("personal") {
        facts.personal = flag(&a, p)?;
    }
    if let Some((a, p)) = fields.get("avoid") {
        facts.avoid = flag(&a, p)?;
    }
    if let Some((a, names)) = fields.get("also_named") {
        facts.also = idents(&a, names)?;
    }
    Ok(facts)
}

fn test_data(at: &str, entries: &[(Box<str>, Node)]) -> Result<TestData, ReadError> {
    let fields = Fields::new(at, entries, &["table", "keep", "why"])?;
    let (t, table) = fields.need("table")?;
    let table = text_of(&t, table)?;
    let (schema, name) = table
        .split_once('.')
        .filter(|(s, n)| !s.trim().is_empty() && !n.trim().is_empty() && !n.contains('.'))
        .map_or_else(|| fail(&t, "expected schema.table"), Ok)?;
    let (k, keep) = fields.need("keep")?;
    let (w, why) = fields.need("why")?;
    Ok(TestData {
        table: Name::new(schema.trim(), name.trim()),
        filter: Filter {
            keep: sql(&k, keep)?,
            why: line(&w, why, LINE_CHARS)?,
        },
    })
}

pub(super) fn term(at: &str, entries: &[(Box<str>, Node)]) -> Result<Term, ReadError> {
    let fields = Fields::new(at, entries, &["name", "also", "sql", "means"])?;
    let (n, name) = fields.need("name")?;
    let (s, text) = fields.need("sql")?;
    let (m, means) = fields.need("means")?;
    let also = match fields.get("also") {
        Some((a, value)) => lines(&a, value, TERM_NAME_CHARS)?,
        None => Vec::new(),
    };
    Ok(Term {
        name: line(&n, name, TERM_NAME_CHARS)?,
        also,
        sql: sql(&s, text)?,
        means: line(&m, means, LINE_CHARS)?,
    })
}

/// A list of lines (or one line, or none), each at most `limit`.
pub(super) fn lines(at: &str, value: &Node, limit: usize) -> Result<Vec<Line>, ReadError> {
    match value {
        Node::Scalar(one) if one.is_empty() => Ok(Vec::new()),
        Node::Scalar(one) => Ok(vec![line_text(at, one, limit)?]),
        Node::List(items) => items.iter().map(|item| line(at, item, limit)).collect(),
        Node::Map(_) => fail(at, "expected a list of lines"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MARK, is_facts};
    use super::*;

    fn orders() -> Facts {
        Facts {
            row: Some(Line::new("One checkout by a customer.").unwrap()),
            per: vec!["id".into()],
            deprecated: None,
            leave_out: vec![Filter {
                keep: "customer_id > 50".into(),
                why: Line::new("internal test accounts").unwrap(),
            }],
            columns: vec![
                ColumnFacts {
                    means: Some(Line::new("Total including VAT.").unwrap()),
                    unit: Some(Unit::Cents),
                    currency: Currency::new("EUR"),
                    ..ColumnFacts::named("total_cents")
                },
                ColumnFacts {
                    time: Some(Time {
                        stored: Zone::new("UTC").unwrap(),
                        reported: Zone::new("Europe/Berlin"),
                    }),
                    ..ColumnFacts::named("placed_at")
                },
                ColumnFacts {
                    codes: vec![
                        Code {
                            value: "pending".into(),
                            means: Line::new("Not paid yet: \"open\".").unwrap(),
                        },
                        Code {
                            value: "yes".into(),
                            means: Line::new("A code that reads like a flag.").unwrap(),
                        },
                    ],
                    ..ColumnFacts::named("status")
                },
                ColumnFacts {
                    personal: true,
                    ..ColumnFacts::named("email")
                },
            ],
            watch: vec![Watch {
                kind: Kind::Duplicates,
                columns: vec!["status".into()],
                line: Line::new("Two rows say \"canceled\": count them as cancelled.").unwrap(),
            }],
            joins: vec![Join {
                column: "id".into(),
                to: Name::new("billing", "payments"),
                to_column: "order_id".into(),
                note: None,
            }],
        }
    }

    #[test]
    fn a_table_reads_back_as_written() {
        let facts = orders();
        let text = facts.to_yaml();
        assert!(is_facts(&text));
        assert!(text.starts_with(MARK));
        assert_eq!(read_table(&text).unwrap(), facts);
        let deprecated = Facts {
            deprecated: Some(Some(Line::new("Use orders_v2.").unwrap())),
            ..Facts::default()
        };
        assert_eq!(read_table(&deprecated.to_yaml()).unwrap(), deprecated);
        let bare = Facts {
            deprecated: Some(None),
            ..Facts::default()
        };
        assert_eq!(read_table(&bare.to_yaml()).unwrap(), bare);
    }

    #[test]
    fn a_database_reads_back_as_written() {
        let facts = DatabaseFacts {
            about: vec![Line::new("A web shop.").unwrap()],
            time: Some(Time {
                stored: Zone::new("UTC").unwrap(),
                reported: Zone::new("Europe/Berlin"),
            }),
            money: Some((Unit::Cents, Currency::new("EUR"))),
            test_data: vec![TestData {
                table: Name::new("public", "customers"),
                filter: Filter {
                    keep: "id > 50".into(),
                    why: Line::new("internal test accounts").unwrap(),
                },
            }],
            terms: vec![
                Term {
                    name: Line::new("Revenue").unwrap(),
                    also: vec![Line::new("sales").unwrap(), Line::new("turnover").unwrap()],
                    sql: "SUM(o.total_cents) FILTER (WHERE o.status = 'delivered')".into(),
                    means: Line::new("Delivered orders' totals.").unwrap(),
                },
                Term {
                    name: Line::new("Refund rate").unwrap(),
                    also: Vec::new(),
                    sql: "avg((o.status = 4)::int)".into(),
                    means: Line::new("Share refunded.").unwrap(),
                },
            ],
            year_starts: Some(2),
            rules: vec![Line::new("Void invoices (status 4) never count as revenue").unwrap()],
        };
        assert!(facts.to_yaml().contains("year_starts: february"));
        assert!(facts.to_yaml().contains("    also:\n      - \"sales\"\n"));
        assert_eq!(read_database(&facts.to_yaml()).unwrap(), facts);
        assert!(read_database("year_starts: smarch").is_err());
    }

    #[test]
    fn what_a_person_or_model_writes_plainly_is_read() {
        let text = "row: One parcel sent for an order.\ncolumns:\n  carrier:\n    means: Who carried it\n    codes:\n      dpd: DPD\n  shipped_at:\n    time: UTC\nwatch:\n  - kind: slow\n    columns: order_id\n    line: Look parcels up by order_id.\n";
        let facts = read_table(text).unwrap();
        assert_eq!(facts.row.unwrap().as_str(), "One parcel sent for an order.");
        assert_eq!(facts.columns.len(), 2);
        assert_eq!(facts.watch[0].columns, vec![Box::from("order_id")]);
    }

    #[test]
    fn a_bad_value_is_refused_saying_where() {
        let long = "x".repeat(LINE_CHARS + 1);
        let cases = [
            (format!("row: {long}"), "row"),
            (
                "columns:\n  total:\n    unit: furlongs\n".to_owned(),
                "columns.total.unit",
            ),
            (
                "columns:\n  total:\n    colour: red\n".to_owned(),
                "columns.total.colour",
            ),
            (
                "watch:\n  - kind: scary\n    line: x\n".to_owned(),
                "watch[1].kind",
            ),
            ("watch:\n  - kind: slow\n".to_owned(), "watch[1]"),
            (
                "leave_out:\n  - keep: \"1 = 1; DROP TABLE x\"\n    why: x\n".to_owned(),
                "leave_out[1].keep",
            ),
            (
                "joins:\n  - column: id\n    to: payments\n".to_owned(),
                "joins[1].to",
            ),
            ("per: [id, id]\n".to_owned(), "per"),
            ("colour: red\n".to_owned(), "colour"),
            (
                "columns:\n  t:\n    reported: UTC\n".to_owned(),
                "columns.t.reported",
            ),
            (
                "columns:\n  t:\n    time: \"Not a zone\"\n".to_owned(),
                "columns.t.time",
            ),
        ];
        for (text, at) in cases {
            let err = read_table(&text).unwrap_err();
            assert_eq!(&*err.at, at, "{text:?}: {err}");
        }
        assert!(
            read_table("row: \"open")
                .unwrap_err()
                .at
                .starts_with("line")
        );
        assert_eq!(
            &*read_database("currency: EUR\n").unwrap_err().at,
            "currency"
        );
        assert_eq!(&*read_database("money: grams\n").unwrap_err().at, "money");
    }
}
