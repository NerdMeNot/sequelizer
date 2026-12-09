//! Importing a file's records into a table, row by row, so one bad row
//! never stops the others and each says what was wrong with it.
//!
//! In one transaction: the records go into a temporary table as text;
//! records whose key is already earlier in the file are set aside; then a
//! PL/pgSQL block inserts each remaining record in its own subtransaction
//! (an update when the key is already in the table), casting each value
//! to its column's type, and notes every failure with the server's words
//! and, where it can tell, the column. A check rolls everything back; an
//! import commits the rows that went in.

use std::fmt::Write as _;

use sequelizer_engine::import::{Kind, Record};
use tokio_postgres::SimpleQueryMessage;

use crate::ddl::name;
use crate::edit::quoted;
use crate::{Error, Result, Server};

/// Records sent to the temporary table per statement.
const BATCH: usize = 500;

/// Rejected records reported one by one; the rest are counted.
pub const SHOWN: usize = 200;

/// One file column and where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column<'a> {
    /// Its place among the file's fields.
    pub file: usize,
    /// The table column it goes into.
    pub name: &'a str,
    /// That column's type, as `format_type` writes it (for a new table,
    /// the type to make it with).
    pub type_name: &'a str,
}

/// What to import, and where.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub columns: &'a [Column<'a>],
    /// Make the table first, from the columns' types.
    pub create: bool,
    /// The table's key, by column name: a record whose key is already
    /// there updates that row. Without one, every record is a new row.
    pub key: &'a [&'a str],
}

/// One record that didn't go in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub line: u32,
    /// Which of the plan's columns, when the server's error tells.
    pub column: Option<usize>,
    pub message: Box<str>,
    /// The SQLSTATE; `23505` too for a key already earlier in the file.
    pub code: Box<str>,
}

/// What an import did, or (checked) would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub inserted: u64,
    pub updated: u64,
    /// The first [`SHOWN`] rejected, in line order.
    pub rejected: Vec<Rejected>,
    /// Every rejected record's line.
    pub lines: Vec<u32>,
    /// How many were rejected, by SQLSTATE and column.
    pub kinds: Vec<(Box<str>, Option<usize>, u64)>,
}

/// How the import ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imported {
    /// Checked (rolled back) or committed.
    Done(Report),
    /// A transaction of the person's is open on this connection.
    InTransaction,
}

/// The type a new table's column is made with, for what its values
/// look like.
#[must_use]
pub const fn type_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "integer",
        Kind::BigInteger => "bigint",
        Kind::Decimal => "numeric",
        Kind::Boolean => "boolean",
        Kind::Date => "date",
        Kind::Timestamp => "timestamptz",
        Kind::Text => "text",
    }
}

/// Whether a column of `type_name` takes values that look like `kind`
/// (text takes anything; a number column takes no words).
#[must_use]
pub fn may_hold(type_name: &str, kind: Kind) -> bool {
    let numeric = [
        "smallint",
        "integer",
        "bigint",
        "numeric",
        "real",
        "double precision",
    ]
    .iter()
    .any(|t| type_name.starts_with(t));
    let temporal = type_name.starts_with("date") || type_name.starts_with("timestamp");
    match kind {
        Kind::Text => !(numeric || temporal || type_name == "boolean"),
        Kind::Integer | Kind::BigInteger => {
            numeric || type_name.starts_with("text") || type_name.starts_with("character")
        }
        Kind::Decimal => {
            ["numeric", "real", "double precision"]
                .iter()
                .any(|t| type_name.starts_with(t))
                || type_name.starts_with("text")
                || type_name.starts_with("character")
        }
        Kind::Boolean => type_name == "boolean" || type_name.starts_with("text"),
        Kind::Date | Kind::Timestamp => temporal || type_name.starts_with("text"),
    }
}

/// What a kind of rejection is, counted: "bad dates", "failed checks".
#[must_use]
pub fn words_for(code: &str, count: u64) -> String {
    let (one, many) = match code {
        "22007" | "22008" => ("bad date", "bad dates"),
        "22P02" | "22003" => ("value of the wrong type", "values of the wrong type"),
        "22001" => ("value too long", "values too long"),
        "23514" => ("failed check", "failed checks"),
        "23502" => ("missing value", "missing values"),
        "23505" => ("repeated key", "repeated keys"),
        "23503" => ("missing reference", "missing references"),
        _ => ("other error", "other errors"),
    };
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The temporary table's statement, and the record batches' statements.
fn load_sql(plan: &Plan<'_>, records: &[Record]) -> Vec<String> {
    let columns = (0..plan.columns.len()).fold(String::new(), |mut out, i| {
        write!(out, ", c{i} text").ok();
        out
    });
    let mut out = vec![format!(
        "CREATE TEMP TABLE sqz_import (line int{columns}) ON COMMIT DROP;
         CREATE TEMP TABLE sqz_import_errors (line int, col int, message text, code text) ON COMMIT DROP;
         CREATE TEMP TABLE sqz_import_counts (inserted bigint, updated bigint) ON COMMIT DROP;
         INSERT INTO pg_temp.sqz_import_counts VALUES (0, 0);"
    )];
    for batch in records.chunks(BATCH) {
        let mut sql = String::from("INSERT INTO pg_temp.sqz_import VALUES ");
        for (n, record) in batch.iter().enumerate() {
            if n > 0 {
                sql.push_str(", ");
            }
            write!(sql, "({}", record.line).ok();
            for column in plan.columns {
                // An empty field is NULL.
                match record.fields.get(column.file).filter(|v| !v.is_empty()) {
                    Some(value) => write!(sql, ", {}", quoted(value)).ok(),
                    None => write!(sql, ", NULL").ok(),
                };
            }
            sql.push(')');
        }
        out.push(sql);
    }
    out
}

/// Sets aside records whose key is already earlier in the file: they
/// would update the row the earlier one made.
fn duplicates_sql(plan: &Plan<'_>) -> Option<String> {
    let at: Vec<usize> = plan
        .key
        .iter()
        .map(|k| plan.columns.iter().position(|c| c.name == *k))
        .collect::<Option<_>>()?;
    if at.is_empty() {
        return None;
    }
    let key: Vec<String> = at.iter().map(|i| format!("c{i}")).collect();
    let key = key.join(", ");
    Some(format!(
        "INSERT INTO pg_temp.sqz_import_errors
         SELECT line, NULL, 'the same key as line ' || first || ', earlier in the file', '23505'
         FROM (SELECT line, first_value(line) OVER w AS first, row_number() OVER w AS n
               FROM pg_temp.sqz_import WINDOW w AS (PARTITION BY {key} ORDER BY line)) d
         WHERE n > 1"
    ))
}

/// A type without its modifier: `character(3)` → `bpchar`,
/// `timestamp(3) with time zone` → `timestamp with time zone`. Values are
/// cast to that, and the column's own assignment then checks length,
/// precision and range: an explicit cast to `character(3)` would cut a
/// longer value to fit without a word.
fn unmodified(type_name: &str) -> String {
    let mut out = String::with_capacity(type_name.len());
    let mut depth = 0_u32;
    for c in type_name.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let plain = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Without a length these mean one character, one bit: their
    // unlimited forms take a value whole.
    match plain.as_str() {
        "character" => "bpchar".to_owned(),
        "bit" => "varbit".to_owned(),
        _ => plain,
    }
}

/// The block that inserts each record in its own subtransaction.
fn insert_block(plan: &Plan<'_>) -> String {
    let relation = format!("{}.{}", name(plan.schema), name(plan.table));
    let names: Vec<String> = plan.columns.iter().map(|c| name(c.name)).collect();
    let values: Vec<String> = plan
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("r.c{i}::{}", unmodified(c.type_name)))
        .collect();
    let keyed = !plan.key.is_empty()
        && plan
            .key
            .iter()
            .all(|k| plan.columns.iter().any(|c| c.name == *k));
    let rest: Vec<String> = plan
        .columns
        .iter()
        .filter(|c| !plan.key.contains(&c.name))
        .map(|c| format!("{0} = EXCLUDED.{0}", name(c.name)))
        .collect();
    let conflict = match (keyed, rest.is_empty()) {
        (false, _) => String::new(),
        (true, true) => format!(
            " ON CONFLICT ({}) DO NOTHING",
            plan.key
                .iter()
                .map(|k| name(k))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (true, false) => format!(
            " ON CONFLICT ({}) DO UPDATE SET {}",
            plan.key
                .iter()
                .map(|k| name(k))
                .collect::<Vec<_>>()
                .join(", "),
            rest.join(", ")
        ),
    };
    // Which value failed to cast: each is tried alone, after the fact.
    let casts = plan.columns.iter().enumerate().fold(String::new(), |mut out, (i, c)| {
        write!(
            out,
            "\n        IF at IS NULL THEN BEGIN PERFORM r.c{i}::{}; EXCEPTION WHEN others THEN at := {i}; END; END IF;",
            unmodified(c.type_name)
        )
        .ok();
        out
    });
    let when = plan
        .columns
        .iter()
        .enumerate()
        .fold(String::new(), |mut out, (i, c)| {
            write!(out, " WHEN {} THEN {i}", quoted(c.name)).ok();
            out
        });
    format!(
        "DO $sqz_import$
DECLARE r record; fresh boolean; m text; c text; col text; at int;
BEGIN
  FOR r IN SELECT t.* FROM pg_temp.sqz_import t
           WHERE NOT EXISTS (SELECT 1 FROM pg_temp.sqz_import_errors e WHERE e.line = t.line)
           ORDER BY t.line LOOP
    BEGIN
      fresh := NULL;
      INSERT INTO {relation} ({names}) VALUES ({values}){conflict} RETURNING (xmax = 0) INTO fresh;
      IF fresh THEN
        UPDATE pg_temp.sqz_import_counts SET inserted = inserted + 1;
      ELSIF NOT fresh THEN
        UPDATE pg_temp.sqz_import_counts SET updated = updated + 1;
      END IF;
    EXCEPTION WHEN others THEN
      GET STACKED DIAGNOSTICS m = MESSAGE_TEXT, c = RETURNED_SQLSTATE, col = COLUMN_NAME;
      at := NULL;
      IF c LIKE '22%' THEN{casts}
      ELSIF col <> '' THEN
        at := CASE col{when} END;
      END IF;
      INSERT INTO pg_temp.sqz_import_errors VALUES (r.line, at, m, c);
    END;
  END LOOP;
END $sqz_import$",
        names = names.join(", "),
        values = values.join(", "),
    )
}

/// The table made from the plan's columns, for an import into a new one.
fn create_sql(plan: &Plan<'_>) -> String {
    let columns: Vec<String> = plan
        .columns
        .iter()
        .map(|c| format!("{} {}", name(c.name), c.type_name))
        .collect();
    format!(
        "CREATE TABLE {}.{} ({})",
        name(plan.schema),
        name(plan.table),
        columns.join(", ")
    )
}

fn rows(messages: &[SimpleQueryMessage]) -> impl Iterator<Item = &tokio_postgres::SimpleQueryRow> {
    messages.iter().filter_map(|m| match m {
        SimpleQueryMessage::Row(row) => Some(row),
        _ => None,
    })
}

fn number<T: std::str::FromStr>(row: &tokio_postgres::SimpleQueryRow, i: usize) -> Option<T> {
    row.get(i)?.parse().ok()
}

impl Server {
    /// Imports `records` as `plan` says, or with `commit` false only
    /// checks what it would do (and changes nothing).
    ///
    /// # Errors
    /// When the connection fails or the import itself can't be set up
    /// (no right to make temporary tables, a type that doesn't exist).
    pub async fn import(
        &mut self,
        plan: &Plan<'_>,
        records: &[Record],
        commit: bool,
    ) -> Result<Imported> {
        if self.in_transaction {
            return Ok(Imported::InTransaction);
        }
        self.close_rows().await?;
        self.client.batch_execute("BEGIN").await?;
        let report = self.import_each(plan, records).await;
        let end = if commit && report.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        match report {
            Ok(report) => {
                self.client.batch_execute(end).await?;
                Ok(Imported::Done(report))
            }
            Err(error) => {
                // The transaction is aborted or the connection gone; the
                // statement's own error is what to report.
                self.client.batch_execute("ROLLBACK").await.ok();
                Err(error)
            }
        }
    }

    async fn import_each(&self, plan: &Plan<'_>, records: &[Record]) -> Result<Report> {
        if plan.create {
            self.client.batch_execute(&create_sql(plan)).await?;
        }
        for sql in load_sql(plan, records) {
            self.client.batch_execute(&sql).await?;
        }
        if let Some(sql) = duplicates_sql(plan) {
            self.client.batch_execute(&sql).await?;
        }
        self.client.batch_execute(&insert_block(plan)).await?;
        let messages = self
            .client
            .simple_query(&format!(
                "SELECT inserted, updated FROM pg_temp.sqz_import_counts;
                 SELECT line, col, message, code FROM pg_temp.sqz_import_errors ORDER BY line LIMIT {SHOWN};
                 SELECT string_agg(line::text, ',' ORDER BY line) FROM pg_temp.sqz_import_errors;
                 SELECT code, col, count(*) FROM pg_temp.sqz_import_errors GROUP BY code, col ORDER BY count(*) DESC, code"
            ))
            .await?;
        // The four statements' rows, told apart by their columns.
        let mut report = Report::default();
        let mut parts = messages.split(|m| matches!(m, SimpleQueryMessage::CommandComplete(_)));
        let counts = parts.next().unwrap_or_default();
        let unexpected = || Error::Unexpected("the import's counts didn't come back".into());
        let count = rows(counts).next().ok_or_else(unexpected)?;
        report.inserted = number(count, 0).ok_or_else(unexpected)?;
        report.updated = number(count, 1).ok_or_else(unexpected)?;
        report.rejected = rows(parts.next().unwrap_or_default())
            .filter_map(|row| {
                Some(Rejected {
                    line: number(row, 0)?,
                    column: number(row, 1),
                    message: row.get(2)?.into(),
                    code: row.get(3)?.into(),
                })
            })
            .collect();
        report.lines = rows(parts.next().unwrap_or_default())
            .filter_map(|row| row.get(0))
            .flat_map(|all| all.split(',').filter_map(|l| l.parse().ok()))
            .collect();
        report.kinds = rows(parts.next().unwrap_or_default())
            .filter_map(|row| Some((row.get(0)?.into(), number(row, 1), number(row, 2)?)))
            .collect();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::{Column, Plan, duplicates_sql, insert_block, load_sql};
    use sequelizer_engine::import::Record;

    const COLUMNS: [Column<'static>; 2] = [
        Column {
            file: 0,
            name: "code",
            type_name: "text",
        },
        Column {
            file: 2,
            name: "Percent",
            type_name: "integer",
        },
    ];

    fn plan(key: &'static [&'static str]) -> Plan<'static> {
        Plan {
            schema: "shop",
            table: "promotions",
            columns: &COLUMNS,
            create: false,
            key,
        }
    }

    #[test]
    fn guesses_fit_columns_or_say_not() {
        use super::{Kind, may_hold, type_for, words_for};
        assert!(may_hold("integer", Kind::Integer));
        assert!(may_hold("numeric(10,2)", Kind::Integer));
        assert!(!may_hold("integer", Kind::Decimal));
        assert!(!may_hold("integer", Kind::Text));
        assert!(may_hold("text", Kind::Date));
        assert!(may_hold("character varying(20)", Kind::Text));
        assert!(!may_hold("date", Kind::Text));
        assert_eq!(type_for(Kind::Timestamp), "timestamptz");
        assert_eq!(words_for("22008", 30), "30 bad dates");
        assert_eq!(words_for("23514", 1), "1 failed check");
    }

    #[test]
    fn values_are_cast_to_the_type_without_its_modifier() {
        use super::unmodified;
        assert_eq!(unmodified("character(3)"), "bpchar");
        assert_eq!(unmodified("bit(8)"), "varbit");
        assert_eq!(unmodified("character varying(20)"), "character varying");
        assert_eq!(unmodified("numeric(10,2)"), "numeric");
        assert_eq!(
            unmodified("timestamp(3) with time zone"),
            "timestamp with time zone"
        );
        assert_eq!(unmodified("integer[]"), "integer[]");
        assert_eq!(unmodified("\"Mood\""), "\"Mood\"");
    }

    #[test]
    fn records_load_as_text_with_empty_as_null() {
        let records = [Record {
            line: 4,
            fields: vec!["it's".into(), "x".into(), String::new().into()],
        }];
        let sql = load_sql(&plan(&["code"]), &records);
        assert_eq!(
            sql.get(1).map(String::as_str),
            Some("INSERT INTO pg_temp.sqz_import VALUES (4, 'it''s', NULL)")
        );
    }

    #[test]
    fn a_keyed_import_updates_and_sets_aside_repeats() {
        let block = insert_block(&plan(&["code"]));
        assert!(
            block.contains(
                "INSERT INTO shop.promotions (code, \"Percent\") VALUES (r.c0::text, r.c1::integer) \
                 ON CONFLICT (code) DO UPDATE SET \"Percent\" = EXCLUDED.\"Percent\" RETURNING"
            ),
            "{block}"
        );
        assert!(block.contains("CASE col WHEN 'code' THEN 0 WHEN 'Percent' THEN 1 END"));
        assert!(duplicates_sql(&plan(&["code"])).is_some_and(|s| s.contains("PARTITION BY c0")));
        // Without a key, or with it unmapped, every record is new.
        assert!(!insert_block(&plan(&[])).contains("ON CONFLICT"));
        assert!(!insert_block(&plan(&["id"])).contains("ON CONFLICT"));
        assert!(duplicates_sql(&plan(&["id"])).is_none());
    }
}
