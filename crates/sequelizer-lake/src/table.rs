//! A table's rows, a page at a time, and edits to them.
//!
//! A lake has no keys, but every row has a `rowid` that is its own for as
//! long as it lives, whatever file it moves to. Pages go along it, and an
//! edit finds its row by it. In a plain file it is a table's key instead,
//! or a row's `rowid` with a hash of all it holds (`file.rs` says why).

use sequelizer_engine::edit::{Applied, Edits, Pending, Refusal, Statement};
use sequelizer_engine::export::{Kind, Writer};
use sequelizer_engine::filter::{Family, Filter, Test};
use sequelizer_engine::result::{CELL_LIMIT, Page, ResultColumn};
use sequelizer_engine::rows::{
    CommonValues, Export, Fields, KeyColumn, Part, RowKey, RowValue, RowsPlan, TableQuery,
    TableRows,
};
use sequelizer_engine::{DdlOptions, DdlSection, Script};

use crate::catalog::{Row, number, owned};
use crate::rows::read_text;
use crate::sql::{literal, name, plain_name, plain_table};
use crate::{Error, Lake, Result};

/// The column every row of a lake's table is known by. It is never one of
/// the table's own: `DuckLake` refuses that name.
pub const ROW_ID: &str = "rowid";

/// Stands for a hash of the whole row, as a second column of its key.
/// `DuckDB` reads no column by this name.
pub(crate) const ROW_HASH: &str = "hash of the row";

/// What a statement calls the table whose rows it takes the hash of.
const ROW: &str = "this_row";

/// How rows are found by their key.
#[derive(Debug, Clone, Copy)]
enum By<'a> {
    RowId,
    RowIdAndHash,
    Columns(&'a [KeyColumn]),
}

impl<'a> By<'a> {
    fn of(key: &'a RowKey) -> Self {
        match key.columns.as_slice() {
            [id] if *id.name == *ROW_ID => Self::RowId,
            [id, hash] if *id.name == *ROW_ID && *hash.name == *ROW_HASH => Self::RowIdAndHash,
            columns => Self::Columns(columns),
        }
    }

    /// The table, called what the key needs.
    fn table(self, relation: String) -> String {
        match self {
            Self::RowIdAndHash => format!("{relation} AS {ROW}"),
            _ => relation,
        }
    }

    /// The key's values, to select.
    fn parts(self) -> Vec<String> {
        match self {
            Self::RowId => vec![ROW_ID.to_owned()],
            Self::RowIdAndHash => vec![ROW_ID.to_owned(), format!("hash({ROW})")],
            Self::Columns(columns) => columns.iter().map(|column| name(&column.name)).collect(),
        }
    }

    /// What rows are in the order of.
    fn order(self, newest: bool) -> String {
        let way = if newest { " DESC" } else { "" };
        let by = match self {
            Self::RowId | Self::RowIdAndHash => vec![ROW_ID.to_owned()],
            Self::Columns(_) => self.parts(),
        };
        let by: Vec<String> = by.iter().map(|part| format!("{part}{way}")).collect();
        by.join(", ")
    }

    /// The rows past the one with `key`.
    fn past(self, key: &[Box<str>]) -> Result<String> {
        match self {
            Self::RowId | Self::RowIdAndHash => Ok(format!(
                "{ROW_ID} > {}",
                id_of(key.first().map(|id| &**id))?
            )),
            Self::Columns(columns) => Ok(format!(
                "({}) > ({})",
                self.parts().join(", "),
                typed(columns, key)?.join(", ")
            )),
        }
    }

    /// The one row with `key`, as SQL a person can read.
    fn at(self, key: &[Box<str>]) -> Result<String> {
        let id = || {
            Ok::<_, Error>(format!(
                "{ROW_ID} = {}",
                id_of(key.first().map(|id| &**id))?
            ))
        };
        match self {
            Self::RowId if key.len() == 1 => id(),
            Self::RowIdAndHash if key.len() == 2 => {
                let hash = key.get(1).and_then(|hash| hash.parse::<u64>().ok());
                let hash = hash.ok_or_else(not_a_key)?;
                Ok(format!("{} AND hash({ROW}) = {hash}", id()?))
            }
            Self::Columns(columns) => Ok(columns
                .iter()
                .zip(typed(columns, key)?)
                .map(|(column, value)| format!("{} = {value}", plain_name(&column.name)))
                .collect::<Vec<_>>()
                .join(" AND ")),
            _ => Err(not_a_key()),
        }
    }
}

fn not_a_key() -> Error {
    Error::Unexpected("a row's key doesn't read".into())
}

/// Each of a key's values as its column's.
fn typed(columns: &[KeyColumn], key: &[Box<str>]) -> Result<Vec<String>> {
    if columns.is_empty() || columns.len() != key.len() {
        return Err(not_a_key());
    }
    Ok(columns
        .iter()
        .zip(key)
        .map(|(column, text)| written(Some(text), &column.type_name))
        .collect())
}

/// How the rows of any of a lake's tables are told apart.
#[must_use]
pub fn row_key() -> RowKey {
    RowKey {
        columns: vec![KeyColumn {
            name: ROW_ID.into(),
            type_name: "BIGINT".into(),
        }],
    }
}

/// A value as a literal of the column's type.
fn value(text: Option<&str>, type_name: &str) -> String {
    match text {
        None => "NULL".to_owned(),
        Some(text) if Family::of(type_name) == Family::Text => literal(text),
        Some(text) => format!("CAST({} AS {type_name})", literal(text)),
    }
}

fn condition(filter: &Filter) -> String {
    let column = name(&filter.column);
    let typed = |text: &str| value(Some(text), &filter.type_name);
    match &filter.test {
        Test::Equals(v) => format!("{column} = {}", typed(v)),
        Test::NotEquals(v) => format!("{column} <> {}", typed(v)),
        Test::OneOf(values) if values.is_empty() => "false".to_owned(),
        Test::OneOf(values) => {
            let values: Vec<String> = values.iter().map(|v| typed(v)).collect();
            format!("{column} IN ({})", values.join(", "))
        }
        Test::Contains(v) => format!(
            "contains(lower(CAST({column} AS VARCHAR)), lower({}))",
            literal(v)
        ),
        Test::Above(v) => format!("{column} > {}", typed(v)),
        Test::Below(v) => format!("{column} < {}", typed(v)),
        Test::AtLeast(v) => format!("{column} >= {}", typed(v)),
        Test::AtMost(v) => format!("{column} <= {}", typed(v)),
        Test::IsNull => format!("{column} IS NULL"),
        Test::IsNotNull => format!("{column} IS NOT NULL"),
        Test::PathEquals { path, value } => format!(
            "json_extract_string({column}, {}) = {}",
            literal(&json_pointer(path)),
            literal(value)
        ),
        Test::InLast { amount, unit } => format!(
            "{column} >= now() - INTERVAL '{amount} {}'",
            unit.word(*amount)
        ),
    }
}

/// Where a value is in JSON, the way `DuckDB` writes it: `/a/0`.
fn json_pointer<S: AsRef<str>>(path: &[S]) -> String {
    path.iter().fold(String::new(), |mut pointer, step| {
        pointer.push('/');
        pointer.push_str(&step.as_ref().replace('~', "~0").replace('/', "~1"));
        pointer
    })
}

/// The filters as a statement's own `WHERE`.
#[must_use]
pub fn where_clause(filters: &[Filter]) -> String {
    filters
        .iter()
        .enumerate()
        .map(|(at, filter)| {
            format!(
                "{} {}",
                if at == 0 { "WHERE" } else { "AND" },
                condition(filter)
            )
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

/// A column a query shows, as SQL: one of the table's, or a member of one.
fn shown_as(query: &TableQuery<'_>, column: &str) -> String {
    query.member(column).map_or_else(
        || name(column),
        |member| format!("({})", json_at(&name(&member.column), &member.path)),
    )
}

/// The members a query reads, as the columns they are shown as.
fn members(query: &TableQuery<'_>) -> impl Iterator<Item = ResultColumn> {
    query.members.iter().map(|member| ResultColumn {
        // The grid's own copy.
        name: member.name.clone(),
        type_name: "VARCHAR".into(),
        numeric: false,
        from: None,
    })
}

fn relation(query: &TableQuery<'_>) -> String {
    By::of(query.key).table(format!("{}.{}", name(query.schema), name(query.table)))
}

/// The columns, each as text cut to one character past what a page keeps
/// (or whole), then the row's key.
fn page_sql(
    query: &TableQuery<'_>,
    columns: &[Box<str>],
    stretch: Stretch<'_>,
    whole: bool,
) -> Result<String> {
    let mut shown: Vec<String> = columns
        .iter()
        .map(|column| {
            let text = format!("CAST({} AS VARCHAR)", shown_as(query, column));
            if whole {
                text
            } else {
                format!("left({text}, {})", CELL_LIMIT + 1)
            }
        })
        .collect();
    let by = By::of(query.key);
    shown.extend(by.parts());
    let mut tests: Vec<String> = query
        .filters
        .iter()
        .map(|filter| format!("({})", condition(filter)))
        .collect();
    if let Some(after) = stretch.after {
        tests.push(by.past(after)?);
    }
    let tests = if tests.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", tests.join(" AND "))
    };
    let asked = query.order.map(|asked| {
        let mut asked = asked.written(shown_as(query, &asked.column));
        asked.push_str(", ");
        asked
    });
    Ok(format!(
        "SELECT {} FROM {}{tests} ORDER BY {}{} LIMIT {} OFFSET {}",
        shown.join(", "),
        relation(query),
        asked.unwrap_or_default(),
        by.order(stretch.newest),
        stretch.count,
        stretch.skip
    ))
}

fn id_of(id: Option<&str>) -> Result<i64> {
    id.and_then(|id| id.parse().ok()).ok_or_else(not_a_key)
}

impl Lake {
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
            .chain(members(query))
            .collect())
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
        let names = names(&columns);
        let parts = query.key.columns.len();
        let stretch = Stretch {
            after: None,
            skip: 0,
            count,
            newest,
        };
        let first = self.page(
            &page_sql(query, &names, stretch, false)?,
            names.len() + parts,
            0,
        )?;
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
        let names = names(&self.shown(query)?);
        let stretch = Stretch {
            after,
            skip,
            count,
            newest: false,
        };
        self.page(
            &page_sql(query, &names, stretch, false)?,
            names.len() + query.key.columns.len(),
            start,
        )
    }

    /// The person's own session where they have a transaction open, so
    /// they see what they changed; else the side one, so nothing open is
    /// disturbed.
    fn page(&self, sql: &str, columns: usize, start: u64) -> Result<Page> {
        let rows = read_text(self.reading(), sql, columns, None)?;
        let cells = rows.iter().flat_map(|row| row.iter().map(Option::as_deref));
        Ok(Page::from_cells(start, columns, cells)?)
    }

    pub(crate) fn reading(&self) -> &duckdb::Connection {
        if self.transaction().is_open() {
            &self.person
        } else {
            &self.side
        }
    }

    pub fn count_table(&self, query: &TableQuery<'_>) -> Result<u64> {
        let sql = format!(
            "SELECT count(*) FROM {} {}",
            relation(query),
            where_clause(query.filters)
        );
        Ok(first(&read_text(self.reading(), &sql, 1, None)?)
            .and_then(|row| number(row, 0))
            .unwrap_or(0))
    }

    /// About how many rows the filters keep, from the plan.
    pub fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan> {
        let sql = format!(
            "SELECT * FROM {} {}",
            relation(query),
            where_clause(query.filters)
        );
        let plan = crate::plan::read(&self.side, &sql, sequelizer_engine::plan::Explain::Plan)?;
        Ok(RowsPlan {
            rows: whole(plan.steps.first().map_or(0.0, |step| step.estimated_rows)),
            index: None,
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
            "SELECT {} FROM {} WHERE {}",
            shown_as(query, column),
            relation(query),
            By::of(query.key).at(key)?
        );
        Ok(match read_text(self.reading(), &sql, 1, Some(1))?.first() {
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
            .map(|((column, type_name), text)| {
                format!("{} = {}", name(column), value(Some(text), type_name))
            })
            .collect();
        let shown = self.columns(schema, table)?;
        let sql = format!(
            "SELECT * FROM {}.{} WHERE {}",
            name(schema),
            name(table),
            tests.join(" AND ")
        );
        let read = read_text(self.reading(), &sql, shown.len(), Some(1))?;
        Ok(read.into_iter().next().map(|row| {
            shown
                .into_iter()
                .zip(row)
                .map(|(column, value)| (column.name, value))
                .collect()
        }))
    }

    /// A column's commonest values, from a sample.
    pub fn common_values(&self, schema: &str, table: &str, column: &str) -> Result<CommonValues> {
        let c = name(column);
        let sql = format!(
            "WITH s AS (SELECT {c} AS v FROM {}.{} LIMIT 200000) \
             SELECT left(CAST(v AS VARCHAR), 200), \
               (count(*) / (SELECT count(*) FROM s))::DOUBLE FROM s WHERE v IS NOT NULL \
             GROUP BY 1 HAVING count(*) > 1 ORDER BY 2 DESC, 1 LIMIT 50",
            name(schema),
            name(table)
        );
        Ok(read_text(&self.side, &sql, 2, None)?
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
        // The names outlive the borrow of `columns` in the statement.
        let names: Vec<Box<str>> = columns.iter().map(|(name, _)| name.clone()).collect();
        let stretch = Stretch {
            after,
            skip: 0,
            count,
            newest: false,
        };
        let sql = page_sql(query, &names, stretch, true)?;
        let read = read_text(
            self.reading(),
            &sql,
            names.len() + query.key.columns.len(),
            None,
        )?;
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
            Export::Insert => insert_rows(query, &names, &rows),
        };
        Ok(Part {
            text,
            rows: taken,
            next,
        })
    }

    /// Runs edits together: all of them, or none.
    pub fn apply_edits(&self, statements: &[Statement]) -> Result<Applied> {
        if self.transaction().is_open() {
            return Ok(Applied::Refused(Refusal::InTransaction));
        }
        self.person.execute_batch("BEGIN")?;
        for (at, statement) in statements.iter().enumerate() {
            let refused = match self.person.execute(&statement.sql, []) {
                Ok(1) => continue,
                Ok(_) => Refusal::Stale { statement: at },
                Err(error) => said(at, error.into()),
            };
            self.person.execute_batch("ROLLBACK")?;
            return Ok(Applied::Refused(refused));
        }
        match self.person.execute_batch("COMMIT") {
            Ok(()) => Ok(Applied::Done {
                rows: u64::try_from(statements.len()).unwrap_or(u64::MAX),
            }),
            Err(error) => match Error::from(error) {
                error if error.lost() => Err(error),
                // Someone else changed the same rows meanwhile; nothing was kept.
                error => Ok(Applied::Refused(said(
                    statements.len().saturating_sub(1),
                    error,
                ))),
            },
        }
    }

    /// A table's details, and what its DDL needs besides.
    pub fn whole_table(&self, schema: &str, table: &str) -> Result<Option<Table>> {
        let Some(details) = self.table(schema, table)? else {
            return Ok(None);
        };
        Ok(Some(Table {
            partitions: if self.is_lake() {
                self.partitions(schema, table)?.into()
            } else {
                Box::default()
            },
            key: self.row_key(&self.keys(schema, table)?, &details.columns),
            details,
        }))
    }
}

/// One table as its page shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub details: sequelizer_engine::TableDetails,
    /// What its files are split by, as DDL writes it.
    pub partitions: Box<[Box<str>]>,
    /// How its rows are told apart, where they can be.
    pub key: Option<RowKey>,
}

/// The statement that would make a table again.
#[must_use]
pub fn table_ddl(schema: &str, name: &str, table: &Table, options: DdlOptions) -> Script {
    let mut script = Script {
        text: String::new(),
        sections: Vec::new(),
    };
    ddl(
        &mut script,
        (schema, name),
        &table.details,
        &table.partitions,
        options,
    );
    script
}

/// A view's definition as the statement that puts it in place of the one
/// there is, to edit.
#[must_use]
pub fn replace_view(schema: &str, name: &str, definition: &str) -> String {
    format!(
        "CREATE OR REPLACE VIEW {} AS\n{}",
        plain_table(schema, name),
        definition.trim_end().trim_end_matches(';')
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
/// `meta->>'$."device"."os"'`.
#[must_use]
pub fn json_path(column: &str, path: &[sequelizer_engine::json::Step]) -> String {
    json_at(&plain_name(column), path)
}

/// The same in any JSON `value`, as SQL.
#[must_use]
pub fn json_at(value: &str, path: &[sequelizer_engine::json::Step]) -> String {
    use sequelizer_engine::json::Step;
    let path: String = path
        .iter()
        .map(|step| match step {
            Step::Key(key) => format!(".\"{}\"", key.replace('"', "\\\"")),
            Step::Index(at) => format!("[{at}]"),
        })
        .collect();
    format!("{value}->>{}", literal(&format!("${path}")))
}

fn first(rows: &[Row]) -> Option<&Row> {
    rows.first()
}

fn names(columns: &[ResultColumn]) -> Vec<Box<str>> {
    // The columns go to the grid; the statement needs only their names.
    columns.iter().map(|column| column.name.clone()).collect()
}

/// An estimate as a count.
fn whole(rows: f64) -> u64 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an estimate, clamped at zero; a cast stops at the largest"
    )]
    let whole = rows.max(0.0) as u64;
    whole
}

fn said(statement: usize, error: Error) -> Refusal {
    let (message, detail) = match error {
        Error::Engine(failure) => (failure.message, failure.hint),
        other => (other.to_string().into(), None),
    };
    Refusal::Server {
        statement,
        message,
        detail,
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
        let by = By::of(self.key);
        let relation = by.table(plain_table(self.schema, self.table));
        match edit {
            Pending::Update { key, changes } => {
                let mut set = Vec::new();
                let mut tests = vec![by.at(key)?];
                for change in changes {
                    let type_name = self.type_of(&change.column)?;
                    let column = plain_name(&change.column);
                    set.push(format!(
                        "{column} = {}",
                        written(change.after.as_deref(), type_name)
                    ));
                    tests.push(format!(
                        "{column} IS NOT DISTINCT FROM {}",
                        written(change.before.as_deref(), type_name)
                    ));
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
                by.at(key)?,
                None,
            )),
            Pending::Insert { values } => {
                let relation = plain_table(self.schema, self.table);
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

/// A value for SQL a person reads: a plain number bare, the rest cast
/// only where text alone would not do.
fn written(text: Option<&str>, type_name: &str) -> String {
    match text {
        Some(text) if Family::of(type_name) == Family::Number && is_number(text) => text.to_owned(),
        text => value(text, type_name),
    }
}

fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    all(whole) && all(part)
}

fn insert_rows(query: &TableQuery<'_>, names: &[Box<str>], rows: &[Vec<Option<&str>>]) -> String {
    let columns: Vec<String> = names.iter().map(|column| plain_name(column)).collect();
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let values: Vec<String> = row
                .iter()
                .map(|value| value.map_or_else(|| "NULL".to_owned(), literal))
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

/// The table's statement, then what it is split by, then its comments.
fn ddl(
    script: &mut Script,
    (schema, table): (&str, &str),
    details: &sequelizer_engine::TableDetails,
    partitions: &[Box<str>],
    options: DdlOptions,
) {
    let relation = plain_table(schema, table);
    let columns: Vec<String> = details
        .columns
        .iter()
        .map(|column| {
            let default = match &column.default {
                Some(sequelizer_engine::ColumnDefault::Expression(text)) => {
                    format!(" DEFAULT {text}")
                }
                Some(sequelizer_engine::ColumnDefault::Generated { expression, .. }) => {
                    format!(" GENERATED ALWAYS AS ({expression})")
                }
                _ => String::new(),
            };
            let required = if column.nullable { "" } else { " NOT NULL" };
            format!(
                "  {} {}{required}{default}",
                plain_name(&column.name),
                column.type_name
            )
        })
        .chain(
            // A file's: DuckDB takes them only as the table is made.
            details
                .constraints
                .iter()
                .filter(|_| options.constraints)
                .map(|constraint| format!("  {}", constraint.definition)),
        )
        .collect();
    let exists = if options.if_not_exists {
        "IF NOT EXISTS "
    } else {
        ""
    };
    section(
        script,
        DdlSection::Table,
        details.columns.len(),
        &format!(
            "CREATE TABLE {exists}{relation} (\n{}\n);",
            columns.join(",\n")
        ),
    );
    if !partitions.is_empty() {
        section(
            script,
            DdlSection::Constraints,
            1,
            &format!(
                "ALTER TABLE {relation} SET PARTITIONED BY ({});",
                partitions.join(", ")
            ),
        );
    }
    let made: Vec<String> = details
        .indexes
        .iter()
        .filter(|index| options.indexes && !index.constraint)
        .map(|index| format!("{};", index.statement))
        .collect();
    if !made.is_empty() {
        section(script, DdlSection::Indexes, made.len(), &made.join("\n"));
    }
    if options.comments {
        let about = details
            .about
            .comment
            .iter()
            .map(|text| format!("COMMENT ON TABLE {relation} IS {};", literal(text)));
        let lines: Vec<String> = about
            .chain(details.columns.iter().filter_map(|column| {
                Some(format!(
                    "COMMENT ON COLUMN {relation}.{} IS {};",
                    plain_name(&column.name),
                    literal(column.comment.as_deref()?)
                ))
            }))
            .collect();
        if !lines.is_empty() {
            section(script, DdlSection::Comments, lines.len(), &lines.join("\n"));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(type_name: &str, test: Test) -> Filter {
        Filter {
            column: "a".into(),
            type_name: type_name.into(),
            test,
        }
    }

    #[test]
    fn a_filter_never_leaves_its_quotes() {
        let sql = condition(&filter("VARCHAR", Test::Equals("x' OR 1=1 --".into())));
        assert_eq!(sql, "\"a\" = 'x'' OR 1=1 --'");
        let sql = condition(&filter(
            "INTEGER",
            Test::OneOf(Box::new(["1".into(), "2".into()])),
        ));
        assert_eq!(sql, "\"a\" IN (CAST('1' AS INTEGER), CAST('2' AS INTEGER))");
        assert_eq!(json_pointer(&["a/b", "0"]), "/a~1b/0");
    }

    #[test]
    fn an_edit_finds_its_row_by_id_and_only_as_it_was_seen() {
        let mut edits = Edits::default();
        edits.set(&["7"], "total", Some("1.50"), Some("2"));
        edits.insert(vec![("note".into(), None)]);
        let target = Target {
            schema: "sales",
            table: "orders",
            key: &row_key(),
            types: &[("total", "DECIMAL(10,2)"), ("note", "VARCHAR")],
        };
        let made = statements(&target, &edits).unwrap();
        assert_eq!(
            made[0].sql,
            "UPDATE sales.orders\nSET total = 2\nWHERE rowid = 7\n  AND total IS NOT DISTINCT FROM 1.50"
        );
        assert_eq!(
            made[1].sql,
            "INSERT INTO sales.orders (note)\nVALUES (NULL)"
        );
        let mut bad = Edits::default();
        bad.toggle_delete(&["1; DROP"]);
        assert!(statements(&target, &bad).is_err());
    }
}
