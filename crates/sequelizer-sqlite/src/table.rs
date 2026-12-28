//! A table's rows, a page at a time, and edits to them.
//!
//! Pages go along the table's key, or along the rows' own numbers where it
//! has none, and an edit finds its row by the same. Those numbers may
//! change when the file is tidied, so with one goes how often the file's
//! structure has changed: a row is then not found, never mistaken for
//! another.

use std::time::Duration;

use sequelizer_engine::edit::{Applied, Edits, Pending, Refusal, Statement};
use sequelizer_engine::export::{Kind, Writer};
use sequelizer_engine::filter::{Family, Filter, Test, Unit};
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_engine::rows::{
    CommonValues, Export, Fields, KeyColumn, Part, RowKey, RowValue, RowsPlan, TableQuery,
    TableRows,
};
use sequelizer_engine::{DdlOptions, DdlSection, Script};

use crate::catalog::{details_sql, made_sql, named, named_sql, number, owned, text};
use crate::keys::{
    Lists, POINTS, VERSION, count, indexes_sql, is_row_id, keys, primary_sql, row_key, triggers,
    triggers_sql,
};
use crate::source::{Database, Source};
use crate::sql::{Affinity, literal, name, plain_name, plain_table, same, written};
use crate::{Error, Result, Sqlite};

/// How often the file's structure has changed, inside a statement.
const CHANGES: &str = "(SELECT schema_version FROM pragma_schema_version)";

/// How long counting what a filter keeps may take before a guess does.
const COUNTING: Duration = Duration::from_millis(200);

/// The rows a table is taken to have that can't be counted by then.
const LARGE: u64 = 100_000_000;

/// The key's values, to select.
fn parts(key: &RowKey) -> Vec<String> {
    key.columns
        .iter()
        .map(|column| {
            if *column.name == *VERSION {
                CHANGES.to_owned()
            } else {
                name(&column.name)
            }
        })
        .collect()
}

/// The key's columns that rows are in the order of.
fn ordered(key: &RowKey) -> &[KeyColumn] {
    if is_row_id(key) {
        key.columns.get(..1).unwrap_or_default()
    } else {
        &key.columns
    }
}

fn not_a_key() -> Error {
    Error::Unexpected("a row's key doesn't read".into())
}

/// The one row with `key`, as SQL a person can read.
fn at(row_key: &RowKey, key: &[Box<str>]) -> Result<String> {
    if row_key.columns.is_empty() || row_key.columns.len() != key.len() {
        return Err(not_a_key());
    }
    Ok(row_key
        .columns
        .iter()
        .zip(key)
        .map(|(column, text)| {
            let value = written(Some(text), &column.type_name);
            if *column.name == *VERSION {
                format!("{CHANGES} = {value}")
            } else {
                format!("{} = {value}", plain_name(&column.name))
            }
        })
        .collect::<Vec<_>>()
        .join(" AND "))
}

/// The rows past the one with `key`.
fn past(row_key: &RowKey, key: &[Box<str>]) -> Result<String> {
    let by = ordered(row_key);
    if by.is_empty() || key.len() != row_key.columns.len() {
        return Err(not_a_key());
    }
    let names: Vec<String> = by.iter().map(|column| name(&column.name)).collect();
    let values: Vec<String> = by
        .iter()
        .zip(key)
        .map(|(column, text)| written(Some(text), &column.type_name))
        .collect();
    Ok(format!("({}) > ({})", names.join(", "), values.join(", ")))
}

fn condition(filter: &Filter) -> String {
    let named = name(&filter.column);
    // A column without a type may hold 5 or '5': either is meant.
    let either = Affinity::of(&filter.type_name) == Affinity::AsGiven;
    let (column, typed): (String, fn(&str, &str) -> String) = if either {
        (format!("CAST({named} AS TEXT)"), |text, _| literal(text))
    } else {
        (named.clone(), |text, type_name| {
            written(Some(text), type_name)
        })
    };
    let is = |text: &str| typed(text, &filter.type_name);
    match &filter.test {
        Test::Equals(v) => format!("{column} = {}", is(v)),
        Test::NotEquals(v) => format!("{column} <> {}", is(v)),
        Test::OneOf(values) if values.is_empty() => "0".to_owned(),
        Test::OneOf(values) => {
            let values: Vec<String> = values.iter().map(|v| is(v)).collect();
            format!("{column} IN ({})", values.join(", "))
        }
        Test::Contains(v) => format!("instr(lower({named}), lower({})) > 0", literal(v)),
        // In order, a number is one whatever the column is.
        Test::Above(v) => format!("{named} > {}", written(Some(v), &filter.type_name)),
        Test::Below(v) => format!("{named} < {}", written(Some(v), &filter.type_name)),
        Test::AtLeast(v) => format!("{named} >= {}", written(Some(v), &filter.type_name)),
        Test::AtMost(v) => format!("{named} <= {}", written(Some(v), &filter.type_name)),
        Test::IsNull => format!("{named} IS NULL"),
        Test::IsNotNull => format!("{named} IS NOT NULL"),
        Test::PathEquals { path, value } => format!(
            "CASE WHEN json_valid({named}) THEN CAST({named} ->> {} AS TEXT) END = {}",
            literal(&json_steps(path)),
            literal(value)
        ),
        Test::InLast { amount, unit } => {
            // SQLite has no weeks.
            let (amount, unit) = match unit {
                Unit::Week => (amount.saturating_mul(7), Unit::Day),
                unit => (*amount, *unit),
            };
            // Times are text or numbers here: read as either.
            format!(
                "datetime({named}, 'auto') >= datetime('now', '-{amount} {}')",
                unit.word(amount)
            )
        }
    }
}

/// Where a value is in JSON, as `SQLite` writes it: `$."a"[0]`.
fn json_steps<S: AsRef<str>>(path: &[S]) -> String {
    path.iter().fold("$".to_owned(), |mut whole, step| {
        let step = step.as_ref();
        let is_place = !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit());
        let key = step.replace('"', "\\\"");
        let parts = if is_place {
            ["[", step, "]"]
        } else {
            [".\"", &key, "\""]
        };
        whole.extend(parts);
        whole
    })
}

/// The filters as a statement's own `WHERE`.
#[must_use]
pub fn where_clause(filters: &[Filter]) -> String {
    filters
        .iter()
        .enumerate()
        .map(|(at, filter)| {
            let word = if at == 0 { "WHERE" } else { "AND" };
            format!("{word} {}", condition(filter))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Which rows, in which order.
#[derive(Clone, Copy)]
struct Stretch<'a> {
    after: Option<&'a [Box<str>]>,
    skip: u64,
    count: u32,
    newest: bool,
}

/// The columns as written (all, where none are), then the row's key.
fn page_sql(
    query: &TableQuery<'_>,
    columns: Option<Vec<String>>,
    stretch: Stretch<'_>,
) -> Result<String> {
    let mut shown = columns.unwrap_or_else(|| vec!["*".to_owned()]);
    shown.extend(parts(query.key));
    let mut tests: Vec<String> = query
        .filters
        .iter()
        .map(|filter| format!("({})", condition(filter)))
        .collect();
    if let Some(after) = stretch.after {
        tests.push(past(query.key, after)?);
    }
    let tests = if tests.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", tests.join(" AND "))
    };
    let way = if stretch.newest { " DESC" } else { "" };
    let order: Vec<String> = ordered(query.key)
        .iter()
        .map(|column| format!("{}{way}", name(&column.name)))
        .collect();
    let asked = query
        .order
        .map(|asked| asked.written(shown_as(query, &asked.column)));
    let order: Vec<String> = asked.into_iter().chain(order).collect();
    Ok(format!(
        "SELECT {} FROM {}{tests} ORDER BY {} LIMIT {} OFFSET {}",
        shown.join(", "),
        name(query.table),
        order.join(", "),
        stretch.count,
        stretch.skip
    ))
}

/// A column a query shows, as SQL: one of the table's, or a member of one.
fn shown_as(query: &TableQuery<'_>, column: &str) -> String {
    query.member(column).map_or_else(
        || name(column),
        |member| json_at(&name(&member.column), &member.path),
    )
}

impl<S: Source> Database<S> {
    /// The columns a query shows: those asked for, or all.
    fn shown(&self, query: &TableQuery<'_>) -> Result<Vec<ResultColumn>> {
        let all = self.columns(query.schema, query.table)?;
        Ok(all
            .into_iter()
            .filter(|column| {
                query
                    .columns
                    .is_none_or(|wanted| wanted.contains(&column.name))
            })
            .map(|column| ResultColumn {
                numeric: Family::of(&column.type_name) == Family::Number,
                name: column.name,
                type_name: column.type_name,
                from: None,
            })
            .chain(query.members.iter().map(|member| ResultColumn {
                // The grid's own copy.
                name: member.name.clone(),
                type_name: "TEXT".into(),
                numeric: false,
                from: None,
            }))
            .collect())
    }

    /// The same as a page reads them.
    fn written<'n>(
        &self,
        query: &TableQuery<'_>,
        columns: impl Iterator<Item = &'n str>,
    ) -> Vec<String> {
        columns
            .map(|column| shown_as(query, column))
            .map(|column| self.source.cut(&column).unwrap_or(column))
            .collect()
    }

    /// The first rows, or the newest with the newest first. A page holds
    /// the row's key after what is shown.
    pub fn table_rows(
        &self,
        query: &TableQuery<'_>,
        count: u32,
        newest: bool,
    ) -> Result<TableRows> {
        let columns = self.shown(query)?;
        let parts = query.key.columns.len();
        let stretch = Stretch {
            after: None,
            skip: 0,
            count,
            newest,
        };
        let shown = self.written(query, columns.iter().map(|column| &*column.name));
        let first = self
            .source
            .page(&page_sql(query, Some(shown), stretch)?, 0)?;
        Ok(TableRows {
            key_at: (columns.len()..columns.len() + parts).collect(),
            columns: columns.into_boxed_slice(),
            first,
        })
    }

    /// The page at `start`: `skip` rows past the row `after`.
    pub fn table_page(
        &self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        skip: u64,
        start: u64,
        count: u32,
    ) -> Result<Page> {
        let stretch = Stretch {
            after,
            skip,
            count,
            newest: false,
        };
        let members = query.members.iter().map(|member| &*member.name);
        let shown = match query.columns {
            Some(columns) => {
                let own = columns.iter().map(|column| &**column);
                Some(self.written(query, own.chain(members)))
            }
            // All of them are what `*` is: nothing to look up for each
            // page, unless each is cut or there are others.
            None if self.source.cut("").is_none() && query.members.is_empty() => None,
            None => {
                let all = self.columns(query.schema, query.table)?;
                let own = all.iter().map(|column| &*column.name);
                Some(self.written(query, own.chain(members)))
            }
        };
        self.source.page(&page_sql(query, shown, stretch)?, start)
    }

    /// How many rows match.
    pub fn count_table(&self, query: &TableQuery<'_>) -> Result<u64> {
        let sql = format!(
            "SELECT count(*) FROM {} {}",
            name(query.table),
            where_clause(query.filters)
        );
        Ok(count(&self.source.read_theirs(&sql)?))
    }

    /// About how many rows the filters keep, and the index that finds
    /// them. `SQLite` guesses none, so they are counted while that is
    /// quick; else it is all of the table's.
    pub fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan> {
        let rest = format!("FROM {} {}", name(query.table), where_clause(query.filters));
        let plan = self
            .source
            .read(&format!("EXPLAIN QUERY PLAN SELECT * {rest}"))?;
        let sql = format!("SELECT count(*) {rest}");
        let counted = self.source.read_within(&sql, COUNTING)?;
        let rows = if let Some(rows) = counted {
            count(&rows)
        } else {
            let of = named(&self.source.read(&named_sql(Some(query.table)))?);
            let counts = self.source.counts(&of.iter().collect::<Vec<_>>())?;
            counts.get(query.table).copied().unwrap_or(LARGE)
        };
        Ok(RowsPlan {
            rows,
            index: plan.iter().find_map(|row| index_in(text(row, 3))),
        })
    }

    /// One value, whole.
    pub fn row_value(
        &self,
        query: &TableQuery<'_>,
        key: &[Box<str>],
        column: &str,
    ) -> Result<RowValue> {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} LIMIT 1",
            shown_as(query, column),
            name(query.table),
            at(query.key, key)?
        );
        Ok(match self.source.read_theirs(&sql)?.first() {
            None => RowValue::Gone,
            Some(row) => owned(row, 0).map_or(RowValue::Null, |text| RowValue::Text(text.into())),
        })
    }

    /// The row whose `columns` (each with its type) hold `values`.
    pub fn referenced_row(
        &self,
        schema: &str,
        table: &str,
        columns: &[(Box<str>, Box<str>)],
        values: &[Box<str>],
    ) -> Result<Option<Fields>> {
        let tests: Vec<String> = columns
            .iter()
            .zip(values)
            .map(|((column, type_name), text)| same(&name(column), Some(text), type_name))
            .collect();
        let shown = self.columns(schema, table)?;
        let sql = format!(
            "SELECT * FROM {} WHERE {} LIMIT 1",
            name(table),
            tests.join(" AND ")
        );
        let read = self.source.read_theirs(&sql)?;
        Ok(read.into_iter().next().map(|row| {
            shown
                .into_iter()
                .zip(row)
                .map(|(column, value)| (column.name, value))
                .collect()
        }))
    }

    /// A column's commonest values, from a sample.
    pub fn common_values(&self, _schema: &str, table: &str, column: &str) -> Result<CommonValues> {
        let sql = format!(
            "WITH s AS MATERIALIZED (SELECT {} AS v FROM {} LIMIT 200000) \
             SELECT substr(CAST(v AS TEXT), 1, 200), count(*) * 1.0 / (SELECT count(*) FROM s) \
             FROM s WHERE v IS NOT NULL \
             GROUP BY v HAVING count(*) > 1 ORDER BY 2 DESC, 1 LIMIT 50",
            name(column),
            name(table)
        );
        Ok(self
            .source
            .read(&sql)?
            .iter()
            .filter_map(|row| Some((owned(row, 0)?, number(row, 1)?)))
            .collect())
    }

    /// The next `count` rows after `after`, written for a file.
    pub fn export_part(
        &self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        count: u32,
        columns: &[(Box<str>, Kind)],
        how: Export,
    ) -> Result<Part> {
        // Both the statement and the rows' own INSERTs say them.
        let names: Vec<Box<str>> = columns.iter().map(|(name, _)| name.clone()).collect();
        let written = names.iter().map(|column| shown_as(query, column));
        let written = written.collect();
        let stretch = Stretch {
            after,
            skip: 0,
            count,
            newest: false,
        };
        let read = self
            .source
            .read_theirs(&page_sql(query, Some(written), stretch)?)?;
        let rows: Vec<Vec<Option<&str>>> = read
            .iter()
            .map(|row| row.iter().take(names.len()).map(Option::as_deref).collect())
            .collect();
        let taken = u32::try_from(rows.len()).unwrap_or(u32::MAX);
        let next = if taken < count {
            None
        } else {
            read.last()
                .and_then(|row| row.get(names.len()..)?.iter().cloned().collect())
        };
        let text = match how {
            Export::Text(format) => {
                let kinds: Vec<(&str, Kind)> = columns.iter().map(|(n, k)| (&**n, *k)).collect();
                let writer = Writer {
                    format,
                    columns: &kinds,
                };
                let mut out = String::new();
                if after.is_none() {
                    writer.header(&mut out);
                }
                for row in &rows {
                    writer.row(row, &mut out);
                }
                out
            }
            Export::Insert if rows.is_empty() => String::new(),
            Export::Insert => {
                let types = self.columns(query.schema, query.table)?;
                insert_rows(query, &names, &rows, |column| {
                    types
                        .iter()
                        .find(|one| *one.name == *column)
                        .map_or("", |one| &one.type_name)
                })
            }
        };
        Ok(Part {
            text,
            rows: taken,
            next,
        })
    }

    /// A table's details, and what its DDL needs besides.
    pub fn whole_table(&self, _schema: &str, table: &str) -> Result<Option<Table>> {
        let asked = [
            made_sql(table),
            named_sql(Some(table)),
            primary_sql(table),
            indexes_sql(table),
            // The statement travels with the others.
            POINTS.to_owned(),
            details_sql(table),
            triggers_sql(table),
        ];
        let read = self.source.read_together(&asked)?;
        let [made, of, primary, indexes, points, columns, fires] = read.as_slice() else {
            return Err(Error::Unexpected("a read went unanswered".into()));
        };
        let of = named(of);
        let (Some(sql), Some(of)) = (made.first().and_then(|row| owned(row, 0)), of.first()) else {
            return Ok(None);
        };
        let keys = keys(
            of,
            &Lists {
                sql: &sql,
                primary,
                indexes,
                points,
            },
        );
        let details = self.details(of, &keys, columns, triggers(fires))?;
        Ok(Some(Table {
            key: row_key(&keys, &details.columns),
            details,
            sql,
        }))
    }
}

impl Sqlite {
    /// Runs edits together: all of them, or none.
    pub fn apply_edits(&self, statements: &[Statement]) -> Result<Applied> {
        if self.transaction().is_open() {
            return Ok(Applied::Refused(Refusal::InTransaction));
        }
        // At once: another program writing is waited for here, not midway.
        self.source.person.execute_batch("BEGIN IMMEDIATE")?;
        for (at, statement) in statements.iter().enumerate() {
            let refused = match self.source.person.execute(&statement.sql, []) {
                Ok(1) => continue,
                Ok(_) => Refusal::Stale { statement: at },
                Err(error) => said(at, &error.into()),
            };
            self.roll_back();
            return Ok(Applied::Refused(refused));
        }
        match self.source.person.execute_batch("COMMIT") {
            Ok(()) => Ok(Applied::Done {
                rows: u64::try_from(statements.len()).unwrap_or(u64::MAX),
            }),
            // A rule that waits until the end was broken: SQLite leaves
            // the transaction open.
            Err(error) => {
                self.roll_back();
                Ok(Applied::Refused(said(
                    statements.len().saturating_sub(1),
                    &error.into(),
                )))
            }
        }
    }

    /// Undoes what is open: some failures have by then.
    pub(crate) fn roll_back(&self) {
        if !self.source.person.is_autocommit() {
            // It is the only thing left to do, and what failed is told.
            self.source.person.execute_batch("ROLLBACK").ok();
        }
    }
}

/// The index a step of a plan reads by.
pub(crate) fn index_in(step: &str) -> Option<Box<str>> {
    let (_, after) = step
        .split_once(" USING INDEX ")
        .or_else(|| step.split_once(" USING COVERING INDEX "))?;
    Some(after.split(" (").next().unwrap_or(after).into())
}

/// One table as its page shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub details: sequelizer_engine::TableDetails,
    /// The statement that made it, as it was typed.
    pub sql: Box<str>,
    /// How its rows are told apart, where they can be.
    pub key: Option<RowKey>,
}

/// The statements that would make a table again: `SQLite` keeps them as
/// they were typed.
#[must_use]
pub fn table_ddl(table: &Table, options: DdlOptions) -> Script {
    let mut script = Script {
        text: String::new(),
        sections: Vec::new(),
    };
    let columns = table.details.columns.len();
    section(
        &mut script,
        DdlSection::Table,
        columns,
        &format!("{};", table.sql),
    );
    let indexes: Vec<String> = table
        .details
        .indexes
        .iter()
        .filter(|index| options.indexes && !index.constraint)
        .map(|index| format!("{};", index.statement))
        .collect();
    let triggers: Vec<String> = table
        .details
        .triggers
        .iter()
        .filter(|_| options.triggers)
        .map(|trigger| format!("{};", trigger.statement))
        .collect();
    for (kind, made) in [
        (DdlSection::Indexes, indexes),
        (DdlSection::Triggers, triggers),
    ] {
        if !made.is_empty() {
            section(&mut script, kind, made.len(), &made.join("\n"));
        }
    }
    script
}

fn section(script: &mut Script, section: DdlSection, count: usize, text: &str) {
    if !script.text.is_empty() {
        script.text.push('\n');
    }
    let start = script.line_count();
    script.text.push_str(text);
    script.text.push('\n');
    script
        .sections
        .push((section, start..script.line_count(), count));
}

/// A view's definition as the statements that put it in place of the one
/// there is, to edit.
#[must_use]
pub fn replace_view(schema: &str, name: &str, definition: &str) -> String {
    let view = plain_table(schema, name);
    format!(
        "DROP VIEW IF EXISTS {view};\nCREATE VIEW {view} AS\n{}",
        crate::sql::body(definition)
    )
}

/// The statements that put a trigger in place of the one there is, to
/// edit.
#[must_use]
pub fn replace_trigger(schema: &str, trigger: &str, statement: &str) -> String {
    format!(
        "DROP TRIGGER IF EXISTS {};\n{statement};\n",
        plain_table(schema, trigger)
    )
}

/// The statement that shows an object's rows.
#[must_use]
pub fn open_sql(schema: &str, name: &str) -> String {
    format!("SELECT * FROM {}", plain_table(schema, name))
}

/// A table's rows, only `columns` of them.
#[must_use]
pub fn columns_sql(schema: &str, name: &str, columns: &[&str]) -> String {
    let columns: Vec<String> = columns.iter().map(|column| plain_name(column)).collect();
    format!(
        "SELECT {} FROM {}",
        columns.join(", "),
        plain_table(schema, name)
    )
}

/// The SQL for the value at `path` in a JSON column, as text:
/// `meta ->> '$."device"."os"'`.
#[must_use]
pub fn json_path(column: &str, path: &[sequelizer_engine::json::Step]) -> String {
    format!("{} ->> {}", plain_name(column), json_place(path))
}

/// The same in any `value`, as SQL: null where that isn't JSON, which
/// `SQLite` would refuse the whole statement for.
#[must_use]
pub fn json_at(value: &str, path: &[sequelizer_engine::json::Step]) -> String {
    let place = json_place(path);
    format!("CASE WHEN json_valid({value}) THEN {value} ->> {place} END")
}

fn json_place(path: &[sequelizer_engine::json::Step]) -> String {
    use sequelizer_engine::json::Step;
    let path: String = path
        .iter()
        .map(|step| match step {
            Step::Key(key) => format!(".\"{}\"", key.replace('"', "\\\"")),
            Step::Index(at) => format!("[{at}]"),
        })
        .collect();
    literal(&format!("${path}"))
}

/// The statement that takes an index away.
#[must_use]
pub fn drop_index(schema: &str, index: &str) -> String {
    format!("DROP INDEX {};", plain_table(schema, index))
}

fn said(statement: usize, error: &Error) -> Refusal {
    Refusal::Server {
        statement,
        message: error.to_string().into(),
        detail: None,
    }
}

/// What a table's edits need to know of it.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub key: &'a RowKey,
    /// Each column's name and type.
    pub types: &'a [(&'a str, &'a str)],
}

/// Each edit as a statement a person can read: one row each, and only if
/// it still holds what they saw.
pub fn statements(target: &Target<'_>, edits: &Edits) -> Result<Vec<Statement>> {
    edits.iter().map(|edit| target.statement(edit)).collect()
}

impl Target<'_> {
    fn type_of(&self, column: &str) -> Result<&str> {
        self.types
            .iter()
            .find(|(name, _)| *name == column)
            .map(|(_, type_name)| *type_name)
            .ok_or_else(|| Error::Unexpected(format!("an edit to unknown column {column}").into()))
    }

    fn statement(&self, edit: &Pending) -> Result<Statement> {
        let relation = plain_table(self.schema, self.table);
        match edit {
            Pending::Update { key, changes } => {
                let mut set = Vec::new();
                let mut tests = vec![at(self.key, key)?];
                for change in changes {
                    let type_name = self.type_of(&change.column)?;
                    let column = plain_name(&change.column);
                    set.push(format!(
                        "{column} = {}",
                        written(change.after.as_deref(), type_name)
                    ));
                    tests.push(same(&column, change.before.as_deref(), type_name));
                }
                Ok(one(
                    format!("UPDATE {relation}\nSET {}\nWHERE ", set.join(", ")),
                    relation,
                    tests.join("\n  AND "),
                    Some("only if nobody changed it"),
                ))
            }
            Pending::Delete { key } => Ok(one(
                format!("DELETE FROM {relation}\nWHERE "),
                relation,
                at(self.key, key)?,
                None,
            )),
            Pending::Insert { values } => {
                let columns: Vec<String> = values.iter().map(|(c, _)| plain_name(c)).collect();
                let values = values
                    .iter()
                    .map(|(column, text)| Ok(written(text.as_deref(), self.type_of(column)?)))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Statement {
                    sql: if columns.is_empty() {
                        format!("INSERT INTO {relation} DEFAULT VALUES")
                    } else {
                        format!(
                            "INSERT INTO {relation} ({})\nVALUES ({})",
                            columns.join(", "),
                            values.join(", ")
                        )
                    },
                    note: None,
                    seen: None,
                })
            }
        }
    }
}

fn one(
    start: String,
    relation: String,
    condition: String,
    note: Option<&'static str>,
) -> Statement {
    Statement {
        sql: start + &condition,
        note,
        seen: Some((relation, condition)),
    }
}

fn insert_rows<'t>(
    query: &TableQuery<'_>,
    names: &[Box<str>],
    rows: &[Vec<Option<&str>>],
    type_of: impl Fn(&str) -> &'t str,
) -> String {
    let columns: Vec<String> = names.iter().map(|column| plain_name(column)).collect();
    let types: Vec<&str> = names.iter().map(|name| type_of(name)).collect();
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let values: Vec<String> = row
                .iter()
                .zip(&types)
                .map(|(value, type_name)| written(*value, type_name))
                .collect();
            format!("  ({})", values.join(", "))
        })
        .collect();
    format!(
        "INSERT INTO {} ({}) VALUES\n{};\n",
        plain_table(query.schema, query.table),
        columns.join(", "),
        rows.join(",\n")
    )
}
