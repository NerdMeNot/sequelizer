//! A table's page, its rows a page at a time, and edits to them.
//!
//! Pages go along the table's key and an edit finds its row by it. A table
//! without one has no number of its own a person may ask for, so its rows
//! are only read, as a query's are.

use std::time::Duration;

use sequelizer_engine::edit::{Applied, Edits, Pending, Refusal, Statement};
use sequelizer_engine::export::{Kind, Writer};
use sequelizer_engine::filter::{Family, Filter, Test};
use sequelizer_engine::json::Step;
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_engine::rows::{
    CommonValues, Export, Fields, KeyColumn, Part as Piece, RowKey, RowValue, RowsPlan, TableQuery,
    TableRows,
};
use sequelizer_engine::{
    About, DdlOptions, DdlSection, Engine, Grant, Partition, Partitions, Privileges, Script, Shape,
    TableDetails, Writes,
};

use crate::catalog::json_column;
use crate::import::STRICT;
use crate::keys::{
    COLUMNS, POINTS, Points, TRIGGERS, column, constraints, count_values, listed, points,
    points_from, row_key, trigger,
};
use crate::line::Row;
use crate::lists::{Part, by_number, number, of_table, owned, text, together};
use crate::object::without_definer;
use crate::plan::{Listed, listed_plan};
use crate::rows::number as first_number;
use crate::sql::{body, literal, name, plain_name, plain_table, same, whole_table, written};
use crate::wire::garbled;
use crate::{Error, MAIN, MySql, Result, refused};

/// How long counting what a filter keeps may take before a guess does.
const COUNTING: Duration = Duration::from_millis(200);

/// Letters of a value a page reads: a little more than it shows, so that
/// one cut here is cut there too.
const SHOWN: usize = sequelizer_engine::result::CELL_LIMIT + 1;

fn not_a_key() -> Error {
    Error::Unexpected("a row's key that doesn't read".into())
}

/// A key's column as its rows are put in order: a list of words is kept in
/// the order they were declared, and compared by the words.
fn in_order(column: &KeyColumn) -> String {
    let named = name(&column.name);
    if column.type_name.starts_with("enum(") || column.type_name.starts_with("set(") {
        format!("CAST({named} AS CHAR)")
    } else {
        named
    }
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
            format!("{} = {value}", plain_name(&column.name))
        })
        .collect::<Vec<_>>()
        .join(" AND "))
}

/// The rows past the one with `key`, said so that the first column's index
/// is used: `(a, b) > (1, 2)` would read all of them.
fn past(row_key: &RowKey, key: &[Box<str>]) -> Result<String> {
    if row_key.columns.is_empty() || key.len() != row_key.columns.len() {
        return Err(not_a_key());
    }
    let pairs: Vec<(String, String)> = row_key
        .columns
        .iter()
        .zip(key)
        .map(|(column, text)| (in_order(column), written(Some(text), &column.type_name)))
        .collect();
    let any: Vec<String> = pairs
        .iter()
        .enumerate()
        .map(|(at, (column, value))| {
            let same = pairs
                .iter()
                .take(at)
                .map(|(column, value)| format!("{column} = {value}"));
            let all: Vec<String> = same.chain([format!("{column} > {value}")]).collect();
            all.join(" AND ")
        })
        .collect();
    match (pairs.as_slice(), any.as_slice()) {
        ([_], [only]) => Ok(only.clone()),
        ([(column, value), ..], any) => Ok(format!(
            "{column} >= {value} AND (({}))",
            any.join(") OR (")
        )),
        _ => Err(not_a_key()),
    }
}

fn condition(filter: &Filter) -> String {
    let column = name(&filter.column);
    let is = |text: &str| written(Some(text), &filter.type_name);
    match &filter.test {
        Test::Equals(v) => format!("{column} = {}", is(v)),
        Test::NotEquals(v) => format!("{column} <> {}", is(v)),
        Test::OneOf(values) if values.is_empty() => "FALSE".to_owned(),
        Test::OneOf(values) => {
            let values: Vec<String> = values.iter().map(|v| is(v)).collect();
            format!("{column} IN ({})", values.join(", "))
        }
        Test::Contains(v) => format!(
            "LOCATE(LOWER({}), LOWER(CAST({column} AS CHAR))) > 0",
            literal(v)
        ),
        Test::Above(v) => format!("{column} > {}", is(v)),
        Test::Below(v) => format!("{column} < {}", is(v)),
        Test::AtLeast(v) => format!("{column} >= {}", is(v)),
        Test::AtMost(v) => format!("{column} <= {}", is(v)),
        Test::IsNull => format!("{column} IS NULL"),
        Test::IsNotNull => format!("{column} IS NOT NULL"),
        Test::PathEquals { path, value } => {
            let path: Vec<Step> = path
                .iter()
                .map(|step| {
                    step.parse()
                        .map_or_else(|_| Step::Key(step.clone()), Step::Index)
                })
                .collect();
            format!("{} = {}", json_at(&column, &path), literal(value))
        }
        Test::InLast { amount, unit } => format!(
            "{column} >= NOW() - INTERVAL {amount} {}",
            unit.word(1).to_ascii_uppercase()
        ),
    }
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

/// The columns as written, then the row's key.
fn page_sql(
    query: &TableQuery<'_>,
    mut shown: Vec<String>,
    stretch: Stretch<'_>,
) -> Result<String> {
    shown.extend(query.key.columns.iter().map(|column| name(&column.name)));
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
    let order: Vec<String> = query
        .key
        .columns
        .iter()
        .map(|column| format!("{}{way}", in_order(column)))
        .collect();
    if order.is_empty() {
        return Err(not_a_key());
    }
    let asked = query
        .order
        .map(|asked| asked.written(shown_as(query, &asked.column)));
    let order: Vec<String> = asked.into_iter().chain(order).collect();
    Ok(format!(
        "SELECT {} FROM {}{tests} ORDER BY {} LIMIT {} OFFSET {}",
        shown.join(", "),
        whole_table(query.schema, query.table),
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

/// The same with a long value cut on the server.
fn cut(sql: String, type_name: &str) -> String {
    let words = type_name.to_ascii_lowercase();
    let is_long = ["text", "json", "varchar"]
        .iter()
        .any(|t| words.contains(t));
    let is_bytes = words.contains("blob") || words.starts_with("varbinary");
    match (is_long, is_bytes) {
        // A page would show the start of its text all the same.
        (true, _) => format!("LEFT(CAST({sql} AS CHAR), {SHOWN})"),
        (_, true) => format!("LEFT({sql}, {SHOWN})"),
        _ => sql,
    }
}

impl MySql {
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
                type_name: "text".into(),
                numeric: false,
                from: None,
            }))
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
        let stretch = Stretch {
            after: None,
            skip: 0,
            count,
            newest,
        };
        let first = self.page(query, &columns, stretch, 0)?;
        let parts = query.key.columns.len();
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
        let columns = self.shown(query)?;
        let stretch = Stretch {
            after,
            skip,
            count,
            newest: false,
        };
        self.page(query, &columns, stretch, start)
    }

    fn page(
        &self,
        query: &TableQuery<'_>,
        columns: &[ResultColumn],
        stretch: Stretch<'_>,
        start: u64,
    ) -> Result<Page> {
        let shown = columns
            .iter()
            .map(|column| cut(shown_as(query, &column.name), &column.type_name))
            .collect();
        let sql = page_sql(query, shown, stretch)?;
        let mut page = Page::new(start, columns.len() + query.key.columns.len());
        let mut spare = String::new();
        self.reading().each(&sql, None, &mut |said, mut row| {
            for column in said {
                let value = row.cell().ok_or_else(garbled)?.bytes();
                page.push(value.map(|value| column.shown(value, &mut spare)))?;
            }
            Ok(())
        })?;
        Ok(page)
    }

    /// How many rows match.
    pub fn count_table(&self, query: &TableQuery<'_>) -> Result<u64> {
        let sql = format!(
            "SELECT COUNT(*) FROM {} {}",
            whole_table(query.schema, query.table),
            where_clause(query.filters)
        );
        first_number(&self.reading().rows(&sql)?).ok_or_else(garbled)
    }

    /// About how many rows the filters keep, and the index that finds
    /// them. The server's guess for a column without an index is a plain
    /// tenth or third, so they are counted while that is quick.
    pub fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan> {
        let rest = format!(
            "FROM {} {}",
            whole_table(query.schema, query.table),
            where_clause(query.filters)
        );
        let plan = listed_plan(&self.side, &format!("SELECT * {rest}"))?;
        let sql = format!("SELECT COUNT(*) {rest}");
        let counted = match self.side.rows_within(&sql, Some(COUNTING)) {
            Ok(rows) => first_number(&rows),
            Err(Error::TooLong(_)) => None,
            Err(error) => return Err(error),
        };
        let guessed = plan.first().map_or(0.0, Listed::kept);
        Ok(RowsPlan {
            // A guess has no more digits than a float keeps.
            rows: counted.unwrap_or_else(|| format!("{guessed:.0}").parse().unwrap_or(0)),
            index: plan
                .into_iter()
                .filter(|step| !matches!(&*step.way, "ALL" | "index"))
                .find_map(|step| step.key),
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
            whole_table(query.schema, query.table),
            at(query.key, key)?
        );
        Ok(match self.reading().rows(&sql)?.first() {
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
                format!("{} = {}", name(column), written(Some(text), type_name))
            })
            .collect();
        let sql = format!(
            "SELECT * FROM {} WHERE {} LIMIT 1",
            whole_table(schema, table),
            tests.join(" AND ")
        );
        let mut found = None;
        self.reading().each(&sql, None, &mut |said, row| {
            let row = crate::line::texts(said, row, &mut String::new())?;
            // The reading keeps the names for the next row.
            let names = said.iter().map(|column| column.name.clone());
            found = Some(names.zip(row).collect());
            Ok(())
        })?;
        Ok(found)
    }

    /// A column's commonest values, from a sample.
    pub fn common_values(&self, schema: &str, table: &str, column: &str) -> Result<CommonValues> {
        let sql = format!(
            "WITH s AS (SELECT {} AS v FROM {} LIMIT 200000) \
             SELECT LEFT(CAST(v AS CHAR), 200), COUNT(*) / (SELECT COUNT(*) FROM s) AS part \
             FROM s WHERE v IS NOT NULL \
             GROUP BY v HAVING COUNT(*) > 1 ORDER BY part DESC, 1 LIMIT 50",
            name(column),
            whole_table(schema, table)
        );
        Ok(self
            .side
            .rows(&sql)?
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
    ) -> Result<Piece> {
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
        let read = self.reading().rows(&page_sql(query, written, stretch)?)?;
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
        Ok(Piece {
            text,
            rows: taken,
            next,
        })
    }

    /// Where a table's checks and everyone's rights on it are read from.
    fn checks_and_grants(&self, table: &str) -> (String, String) {
        let of = of_table(table);
        let checks = if self.engine == Engine::MariaDb {
            format!(
                "FROM information_schema.CHECK_CONSTRAINTS c WHERE CONSTRAINT_SCHEMA = DATABASE() \
                 AND TABLE_NAME = {}",
                literal(table)
            )
        } else {
            format!(
                "FROM information_schema.CHECK_CONSTRAINTS c \
                 JOIN information_schema.TABLE_CONSTRAINTS t \
                   ON t.CONSTRAINT_SCHEMA = c.CONSTRAINT_SCHEMA \
                   AND t.CONSTRAINT_NAME = c.CONSTRAINT_NAME AND t.CONSTRAINT_TYPE = 'CHECK' \
                 WHERE t.TABLE_SCHEMA = DATABASE() AND t.TABLE_NAME = {}",
                literal(table)
            )
        };
        let grants = format!(
            "FROM (SELECT GRANTEE, PRIVILEGE_TYPE FROM information_schema.TABLE_PRIVILEGES \
               WHERE {of} \
             UNION ALL SELECT GRANTEE, PRIVILEGE_TYPE FROM information_schema.SCHEMA_PRIVILEGES \
               WHERE DATABASE() LIKE TABLE_SCHEMA \
             UNION ALL SELECT GRANTEE, PRIVILEGE_TYPE FROM information_schema.USER_PRIVILEGES) p \
             WHERE GRANTEE NOT LIKE '''mysql.%' AND GRANTEE NOT LIKE '''mariadb.sys%'"
        );
        (checks, grants)
    }

    /// A table's details, and the statement that makes it.
    pub fn whole_table(&self, _schema: &str, table: &str) -> Result<Option<Table>> {
        let index_columns = self.index_columns();
        let of = of_table(table);
        let (checks, grants) = self.checks_and_grants(table);
        let read = together(
            &self.side,
            &[
                Part::new(
                    &[
                        "TABLE_COMMENT",
                        "TABLE_ROWS",
                        "DATA_LENGTH",
                        "INDEX_LENGTH",
                        "CREATE_OPTIONS",
                        "CURRENT_USER()",
                        "COALESCE(CURRENT_ROLE(), 'NONE')",
                    ],
                    format!("FROM information_schema.TABLES WHERE {of}"),
                ),
                Part::new(
                    &COLUMNS,
                    format!("FROM information_schema.COLUMNS WHERE {of}"),
                ),
                Part::new(
                    &index_columns,
                    format!("FROM information_schema.STATISTICS WHERE {of}"),
                ),
                Part::new(
                    &POINTS,
                    points_from(&format!(
                        "AND (k.TABLE_NAME = {0} OR (k.REFERENCED_TABLE_NAME = {0} \
                         AND k.REFERENCED_TABLE_SCHEMA = DATABASE()))",
                        literal(table)
                    )),
                ),
                Part::new(&["c.CONSTRAINT_NAME", "c.CHECK_CLAUSE"], checks),
                Part::new(
                    &TRIGGERS,
                    format!(
                        "FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE() \
                         AND EVENT_OBJECT_TABLE = {}",
                        literal(table)
                    ),
                ),
                Part::new(&["GRANTEE", "PRIVILEGE_TYPE"], grants),
                Part::new(
                    &PARTITIONS,
                    format!(
                        "FROM information_schema.PARTITIONS \
                         WHERE {of} AND PARTITION_NAME IS NOT NULL"
                    ),
                ),
            ],
        )?;
        let Ok(
            [
                about,
                columns,
                indexes,
                keys,
                checks,
                triggers,
                grants,
                parts,
            ],
        ) = <[Vec<Row>; 8]>::try_from(read)
        else {
            return Err(garbled());
        };
        let Some(about) = about.first() else {
            return Ok(None);
        };
        let details = self.details(
            table,
            Lists {
                about,
                columns,
                indexes,
                keys: points(keys),
                checks,
                triggers,
                grants: &grants,
                parts,
            },
        )?;
        let sql = self.made("TABLE", table)?.unwrap_or_default();
        Ok(Some(Table {
            key: details.1,
            details: details.0,
            sql,
        }))
    }

    fn details(&self, table: &str, lists: Lists<'_>) -> Result<(TableDetails, Option<RowKey>)> {
        let Lists {
            about,
            mut columns,
            indexes,
            keys,
            checks,
            mut triggers,
            grants,
            mut parts,
        } = lists;
        by_number(&mut parts, 0);
        by_number(&mut columns, 8);
        by_number(&mut triggers, 5);
        let json: Vec<String> = checks
            .iter()
            .filter_map(|row| json_column(text(row, 1)))
            .collect();
        let quotes = self.engine == Engine::MariaDb;
        let may_insert = columns
            .iter()
            .any(|row| text(row, 6).split(',').any(|may| may == "insert"));
        let mut columns: Vec<_> = columns
            .iter()
            .map(|row| column(row, json.iter().any(|name| name == text(row, 0)), quotes))
            .collect();
        let made = listed(indexes);
        count_values(&mut columns, &made);
        let (sizes, reads) = (
            self.index_sizes(Some(table))?,
            self.index_reads(Some(table))?,
        );
        let figure = |all: &[(Box<str>, Box<str>, u64)], index: &str| {
            let found = all.iter().find(|(_, name, _)| **name == *index);
            found.map(|(_, _, figure)| *figure)
        };
        let indexes = made
            .iter()
            .map(|one| {
                let mut index = one.index(table);
                index.bytes = figure(&sizes, &one.name).unwrap_or(0);
                index.scans = figure(&reads, &one.name);
                index
            })
            .collect();
        let is_mine = |points: &&Points| points.table.eq_ignore_ascii_case(table);
        let mine: Vec<Points> = keys.iter().filter(is_mine).cloned().collect();
        let checks: Vec<Row> = checks
            .into_iter()
            // That one is the column's type.
            .filter(|row| json_column(text(row, 1)).is_none())
            .collect();
        let key = row_key(&made, &columns);
        let details = TableDetails {
            about: About {
                owner: "".into(),
                comment: owned(about, 0).filter(|comment| !comment.is_empty()),
                shape: if text(about, 4).contains("partitioned") {
                    Shape::Partitioned
                } else {
                    Shape::Plain
                },
                rows: number(about, 1),
                heap_bytes: number(about, 2).unwrap_or(0),
                index_bytes: number(about, 3).unwrap_or(0),
                toast_bytes: 0,
                stats_since: None,
                dead_rows: None,
                live_rows: None,
                vacuumed: None,
                analyzed: None,
                tablespace: None,
            },
            constraints: constraints(&made, &mine, &checks),
            indexes,
            points_to: mine.iter().map(Points::as_seen_here).collect(),
            pointed_from: keys
                .iter()
                .filter(|points| &*points.schema == MAIN && points.to.eq_ignore_ascii_case(table))
                .map(Points::as_seen_there)
                .collect(),
            triggers: triggers.iter().map(trigger).collect(),
            row_security: false,
            writes: Writes {
                insert: may_insert,
                delete: may_delete(about, grants),
            },
            policies: Vec::new(),
            grants: granted(grants),
            depends_on: Vec::new(),
            used_by: self.used_by(table)?,
            partitions: partitions(&parts),
            part_of: None,
            columns,
        };
        Ok((details, key))
    }

    /// Runs edits together: all of them, or none. In a session of their own,
    /// set up as the one their rows were read in: what the person has set
    /// in theirs (another time zone) would make a key's text another key.
    pub fn apply_edits(&self, statements: &[Statement]) -> Result<Applied> {
        if self.person.is_open() {
            return Ok(Applied::Refused(Refusal::InTransaction));
        }
        if statements.len() > 1
            && let Some(table) = statements.first().and_then(|first| first_named(&first.sql))
            && self.keeps_at_once(&table)?
        {
            return Err(refused(format!(
                "{table} is kept by a storage engine without transactions, so several changes \
                 can't be made together or not at all. Commit them one at a time"
            )));
        }
        let line = self.another()?;
        line.run(STRICT)?;
        line.run("START TRANSACTION")?;
        for (at, statement) in statements.iter().enumerate() {
            let refused = match line.run(&statement.sql) {
                Ok(done) if done.rows == 1 => continue,
                Ok(_) => Refusal::Stale { statement: at },
                Err(error) if error.lost() => return Err(error),
                Err(error) => said(at, &error),
            };
            line.run("ROLLBACK")?;
            return Ok(Applied::Refused(refused));
        }
        line.run("COMMIT")?;
        Ok(Applied::Done {
            rows: u64::try_from(statements.len()).unwrap_or(u64::MAX),
        })
    }
}

/// The table a change written here is to: quoted where it needs to be.
fn first_named(sql: &str) -> Option<String> {
    let rest = ["UPDATE ", "DELETE FROM ", "INSERT INTO "]
        .into_iter()
        .find_map(|start| sql.strip_prefix(start))?;
    let Some(rest) = rest.strip_prefix('`') else {
        let plain = rest.split(|c: char| c.is_whitespace() || c == '(').next()?;
        return Some(plain.to_owned());
    };
    let mut name = String::new();
    let mut letters = rest.chars().peekable();
    while let Some(letter) = letters.next() {
        // Two are one, inside a name.
        if letter == '`' && letters.next_if_eq(&'`').is_none() {
            return Some(name);
        }
        name.push(letter);
    }
    None
}

/// What a table's page is made of, as read.
struct Lists<'a> {
    about: &'a Row,
    columns: Vec<Row>,
    indexes: Vec<Row>,
    keys: Vec<Points>,
    checks: Vec<Row>,
    triggers: Vec<Row>,
    grants: &'a [Row],
    parts: Vec<Row>,
}

/// Whether this login may delete the table's rows: by a right of its own, or
/// by a role's, which the server is left to say.
fn may_delete(about: &Row, grants: &[Row]) -> bool {
    let (user, host) = text(about, 5).rsplit_once('@').unwrap_or_default();
    let me = format!("'{user}'@'{host}'");
    let has_role = text(about, 6) != "NONE";
    has_role
        || grants
            .iter()
            .any(|row| text(row, 0) == me && text(row, 1) == "DELETE")
}

/// What is asked of each partition. One split again has a line for each of
/// the parts it is split into.
const PARTITIONS: [&str; 10] = [
    "PARTITION_ORDINAL_POSITION",
    "PARTITION_NAME",
    "PARTITION_METHOD",
    "PARTITION_EXPRESSION",
    "PARTITION_DESCRIPTION",
    "SUBPARTITION_METHOD",
    "SUBPARTITION_EXPRESSION",
    "TABLE_ROWS",
    "DATA_LENGTH",
    "INDEX_LENGTH",
];

/// The partitions, in the server's order: `rows` are sorted by it.
fn partitions(rows: &[Row]) -> Option<Partitions> {
    // `RANGE COLUMNS` and "`at`" as `RANGE COLUMNS (at)`.
    let split = |row: &Row, at: usize| {
        let method = owned(row, at)?;
        let on = text(row, at + 1).replace('`', "");
        Some(if on.is_empty() {
            method
        } else {
            format!("{method} ({on})").into()
        })
    };
    let by = split(rows.first()?, 2)?;
    let mut parts: Vec<Partition> = Vec::new();
    for row in rows {
        let count = number::<u64>(row, 7);
        let bytes = number::<u64>(row, 8).unwrap_or(0) + number::<u64>(row, 9).unwrap_or(0);
        match parts.last_mut() {
            Some(part) if *part.name == *text(row, 1) => {
                part.rows = part.rows.zip(count).map(|(one, other)| one + other);
                part.bytes += bytes;
            }
            _ => parts.push(Partition {
                schema: None,
                name: text(row, 1).into(),
                holds: holds(text(row, 2), text(row, 4)).into(),
                by: split(row, 5),
                rows: count,
                bytes,
            }),
        }
    }
    Some(Partitions { by, parts })
}

/// Which rows a partition keeps, as `CREATE TABLE` says it; the ones the
/// server spreads by a hash say nothing.
fn holds(method: &str, limit: &str) -> String {
    match limit {
        "" => String::new(),
        "MAXVALUE" => "LESS THAN MAXVALUE".to_owned(),
        _ if method.starts_with("RANGE") => format!("LESS THAN ({limit})"),
        _ if method.starts_with("LIST") => format!("IN ({limit})"),
        _ => limit.to_owned(),
    }
}

/// Each login's rights on the table, wherever they were given.
fn granted(rows: &[Row]) -> Vec<Grant> {
    let mut grants: Vec<Grant> = Vec::new();
    for row in rows {
        let Some(may) = Privileges::named(text(row, 1)) else {
            continue;
        };
        let role = text(row, 0).replace('\'', "");
        match grants.iter_mut().find(|grant| *grant.role == *role) {
            Some(grant) => grant.privileges = grant.privileges.with(may),
            None => grants.push(Grant {
                role: role.into(),
                privileges: may,
                owner: false,
                logins: Vec::new(),
            }),
        }
    }
    grants.sort_by(|a, b| a.role.cmp(&b.role));
    grants
}

/// One table as its page shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub details: TableDetails,
    /// The statement that makes it, as the server writes it.
    pub sql: Box<str>,
    /// How its rows are told apart, where they can be.
    pub key: Option<RowKey>,
}

/// The statements that would make a table again. Its keys, rules, indexes
/// and comments are in the first, as the server says it.
#[must_use]
pub fn table_ddl(table: &Table, options: DdlOptions) -> Script {
    let mut script = Script::default();
    let made = if options.if_not_exists {
        table
            .sql
            .replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1)
    } else {
        table.sql.to_string()
    };
    section(
        &mut script,
        DdlSection::Table,
        table.details.columns.len(),
        &format!("{made};"),
    );
    let triggers: Vec<String> = table
        .details
        .triggers
        .iter()
        .filter(|_| options.triggers)
        .map(|trigger| format!("{};", trigger.statement))
        .collect();
    if !triggers.is_empty() {
        section(
            &mut script,
            DdlSection::Triggers,
            triggers.len(),
            &triggers.join("\n\n"),
        );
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

/// A view's definition in place of the one there is, to edit.
#[must_use]
pub fn replace_view(schema: &str, name: &str, definition: &str) -> String {
    format!(
        "CREATE OR REPLACE VIEW {} AS\n{}",
        plain_table(schema, name),
        body(definition)
    )
}

/// The statements that put a trigger in place of the one there is, to
/// edit.
#[must_use]
pub fn replace_trigger(schema: &str, trigger: &str, statement: &str) -> String {
    format!(
        "DROP TRIGGER IF EXISTS {};\n{};\n",
        plain_table(schema, trigger),
        without_definer(statement)
    )
}

/// Rows as an `INSERT`, their columns given by name and type.
#[must_use]
pub fn rows_as_insert(
    schema: &str,
    table: &str,
    columns: &[(&str, &str)],
    rows: &[Vec<Option<&str>>],
) -> String {
    let names: Vec<String> = columns.iter().map(|(name, _)| plain_name(name)).collect();
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let values = row.iter().zip(columns);
            let values: Vec<String> = values
                .map(|(value, (_, type_name))| written(*value, type_name))
                .collect();
            format!("  ({})", values.join(", "))
        })
        .collect();
    format!(
        "INSERT INTO {} ({}) VALUES\n{};\n",
        plain_table(schema, table),
        names.join(", "),
        rows.join(",\n")
    )
}

/// The statement that writes comments of a table and its columns. A
/// column's is part of what it is, so each is said again whole, as `made`
/// (the server's own `CREATE TABLE`) has it: nothing else about it changes.
/// One that `made` hasn't got is left out.
#[must_use]
pub fn comment_on(
    table: &str,
    made: &str,
    about: Option<&str>,
    columns: &[(Box<str>, String)],
) -> String {
    let said = columns.iter().filter_map(|(column, comment)| {
        let begins = format!("{} ", name(column));
        let line = made
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with(&begins))?;
        let line = line.strip_suffix(',').unwrap_or(line);
        Some(format!("  MODIFY COLUMN {}", with_comment(line, comment)))
    });
    let parts: Vec<String> = said
        .chain(about.map(|about| format!("  COMMENT = {}", literal(about))))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(
        "ALTER TABLE {}\n{};\n",
        plain_name(table),
        parts.join(",\n")
    )
}

/// A column as its table's statement has it, with this comment for the one
/// it had.
fn with_comment(column: &str, comment: &str) -> String {
    let comment = format!(" COMMENT {}", literal(comment));
    if let Some(at) = outside(column, " COMMENT '") {
        let (before, rest) = column.split_at(at);
        let text = rest.strip_prefix(" COMMENT '").unwrap_or_default();
        let after = text.get(text_end(text)..).unwrap_or_default();
        return format!("{before}{comment}{after}");
    }
    // `MariaDB` takes a column's own rule last.
    let at = outside(column, " CHECK (").unwrap_or(column.len());
    let (before, after) = column.split_at(at);
    format!("{before}{comment}{after}")
}

/// Where a text ends, past its closing quote: `it''s' NOT NULL` at 6.
fn text_end(text: &str) -> usize {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '\'' if chars.next_if(|(_, next)| *next == '\'').is_none() => return at + 1,
            _ => {}
        }
    }
    text.len()
}

/// Where `words` begin in `sql`, outside its texts, names and brackets.
fn outside(sql: &str, words: &str) -> Option<usize> {
    let mut quoted: Option<char> = None;
    let mut deep = 0_u32;
    let mut escaped = false;
    sql.char_indices().find_map(|(at, c)| {
        if escaped {
            escaped = false;
            return None;
        }
        if let Some(quote) = quoted {
            // One doubled closes and opens again: the same.
            escaped = c == '\\' && quote == '\'';
            quoted = quoted.filter(|_| c != quote);
            return None;
        }
        match c {
            '\'' | '`' => quoted = Some(c),
            '(' => deep += 1,
            ')' => deep = deep.saturating_sub(1),
            _ => {}
        }
        (deep == 0 && sql.get(at..)?.starts_with(words)).then_some(at)
    })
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

/// The statement that says what a login may do, for a person to run.
#[must_use]
pub fn privilege_check() -> String {
    "SHOW GRANTS FOR CURRENT_USER".to_owned()
}

/// The SQL for the value at `path` in a JSON column, as text. `MariaDB`
/// has no `->>`, so it is written out for both.
#[must_use]
pub fn json_path(column: &str, path: &[Step]) -> String {
    json_at(&plain_name(column), path)
}

/// The same in any `value`, as SQL.
#[must_use]
pub fn json_at(value: &str, path: &[Step]) -> String {
    format!("JSON_UNQUOTE(JSON_EXTRACT({value}, {}))", json_place(path))
}

fn json_place(path: &[Step]) -> String {
    let path: String = path
        .iter()
        .map(|step| match step {
            Step::Key(key) => {
                format!(".\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
            }
            Step::Index(at) => format!("[{at}]"),
        })
        .collect();
    literal(&format!("${path}"))
}

/// The statement that takes an index away: its name is only its table's.
#[must_use]
pub fn drop_index(schema: &str, table: &str, index: &str) -> String {
    format!(
        "DROP INDEX {} ON {};",
        plain_name(index),
        plain_table(schema, table)
    )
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
                    // With nothing said, `() VALUES ()` is a row of defaults.
                    sql: format!(
                        "INSERT INTO {relation} ({})\nVALUES ({})",
                        columns.join(", "),
                        values.join(", ")
                    ),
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
    let columns: Vec<_> = names.iter().map(|name| (&**name, type_of(name))).collect();
    rows_as_insert(query.schema, query.table, &columns, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column's comment is said with all else the server says of it.
    #[test]
    fn a_comment_changes_nothing_else_about_its_column() {
        let made = "CREATE TABLE `refunds` (\n  \
                    `id` int NOT NULL AUTO_INCREMENT,\n  \
                    `who` varchar(40) DEFAULT 'it''s COMMENT ''x' COMMENT 'old, (one)\\'s' /*!80023 INVISIBLE */,\n  \
                    `doc` longtext DEFAULT NULL CHECK (json_valid(`doc`)),\n  \
                    PRIMARY KEY (`id`)\n) ENGINE=InnoDB";
        let say = |about, columns: &[(&str, &str)]| {
            let columns: Vec<(Box<str>, String)> = columns
                .iter()
                .map(|(name, words)| ((*name).into(), (*words).to_owned()))
                .collect();
            comment_on("refunds", made, about, &columns)
        };
        assert_eq!(
            say(
                Some("One refund"),
                &[
                    ("id", "Its number"),
                    ("who", "Whoever's"),
                    ("doc", "All of it"),
                    ("gone", "x")
                ]
            ),
            "ALTER TABLE refunds\n  \
             MODIFY COLUMN `id` int NOT NULL AUTO_INCREMENT COMMENT 'Its number',\n  \
             MODIFY COLUMN `who` varchar(40) DEFAULT 'it''s COMMENT ''x' COMMENT 'Whoever''s' /*!80023 INVISIBLE */,\n  \
             MODIFY COLUMN `doc` longtext DEFAULT NULL COMMENT 'All of it' CHECK (json_valid(`doc`)),\n  \
             COMMENT = 'One refund';\n"
        );
        assert_eq!(say(None, &[("gone", "x")]), "");
    }

    fn key(columns: &[(&str, &str)]) -> RowKey {
        RowKey {
            columns: columns
                .iter()
                .map(|(name, type_name)| KeyColumn {
                    name: (*name).into(),
                    type_name: (*type_name).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_next_page_is_found_by_the_first_columns_index() {
        let two = key(&[("a", "int"), ("b", "varchar(9)")]);
        assert_eq!(
            past(&two, &["1".into(), "x'y".into()]).unwrap(),
            "`a` >= 1 AND ((`a` > 1) OR (`a` = 1 AND `b` > 'x''y'))"
        );
        let one = key(&[("a", "enum('z','b')")]);
        assert_eq!(
            past(&one, &["z".into()]).unwrap(),
            "CAST(`a` AS CHAR) > 'z'"
        );
        assert!(past(&key(&[]), &[]).is_err());
        assert!(at(&two, &["1".into()]).is_err());
    }

    #[test]
    fn json_is_reached_the_way_both_servers_know() {
        let path = [Step::Key("a\"b".into()), Step::Index(2)];
        assert_eq!(
            json_path("order", &path),
            "JSON_UNQUOTE(JSON_EXTRACT(`order`, '$.\"a\\\\\"b\"[2]'))"
        );
    }

    #[test]
    fn a_long_value_is_cut_where_it_is_kept() {
        assert_eq!(cut("`a`".into(), "int"), "`a`");
        assert_eq!(
            cut("`a`".into(), "longtext"),
            "LEFT(CAST(`a` AS CHAR), 4097)"
        );
        assert_eq!(cut("`a`".into(), "blob"), "LEFT(`a`, 4097)");
    }
}
