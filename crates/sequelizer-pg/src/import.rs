//! Importing a file's records into a table so one bad row never stops
//! the others and each says what was wrong with it, taking the same
//! memory here for a file of any size.
//!
//! In one transaction: the records come from a [`Source`] in batches and
//! stream into a temporary table as text, by one `COPY`; records whose key is already
//! earlier in the file are set aside; then a PL/pgSQL function takes the
//! rest a chunk at a time. Each chunk goes in as one statement (an update
//! where the key is already in the table), casting each value to its
//! column's type; only a chunk that fails is tried again record by
//! record, each in its own subtransaction, noting every failure with the
//! server's words and, where it can tell, the column. Between batches and
//! chunks the caller hears how far it got and may stop it. A check rolls
//! everything back; an import commits the rows that went in.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::future::poll_fn;
use std::pin::pin;

use futures_sink::Sink as _;
use sequelizer_engine::import::{Kind, Record};
use tokio_postgres::SimpleQueryMessage;

use crate::ddl::name;
use crate::edit::quoted;
use crate::{Error, Result, Server};

/// Records tried per call of the chunk function: a statement short
/// enough that stopping waits for little.
const CHUNK: u32 = 2000;

/// The longest of a rejected record's value and message sent back.
const SHOWN_CHARS: u32 = 200;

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

/// Where an import's records come from, a batch at a time.
pub trait Source {
    /// The next batch; `None` at the end; why not, when the rest can't
    /// be read.
    fn next(
        &mut self,
    ) -> impl Future<Output = Option<std::result::Result<Vec<Record>, Box<str>>>> + Send;
}

/// How far an import has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Progress {
    #[default]
    Starting,
    /// Records sent to the server so far.
    Sent(u64),
    /// Records tried, of those sent.
    Tried { done: u64, of: u64 },
}

/// One record that didn't go in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub line: u32,
    /// Which of the plan's columns, when the server's error tells.
    pub column: Option<usize>,
    /// The record's value in that column, cut short (`None` for an empty
    /// field, or no column).
    pub value: Option<Box<str>>,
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
    /// How many were rejected in all.
    pub failed: u64,
    /// The rejected records, as runs of records next to each other in
    /// the file: the first's line and the last's. A file that fails
    /// throughout is one run.
    pub runs: Vec<(u32, u32)>,
    /// How many were rejected, by SQLSTATE and column.
    pub kinds: Vec<(Box<str>, Option<usize>, u64)>,
}

impl Report {
    /// Whether the record on `line` was rejected.
    #[must_use]
    pub fn rejects(&self, line: u32) -> bool {
        let at = self.runs.partition_point(|(first, _)| *first <= line);
        at.checked_sub(1)
            .and_then(|i| self.runs.get(i))
            .is_some_and(|(_, last)| line <= *last)
    }
}

/// How the import ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imported {
    /// Checked (rolled back) or committed.
    Done(Report),
    /// A transaction of the person's is open on this connection.
    InTransaction,
    /// The caller stopped it: rolled back, nothing written.
    Stopped,
    /// The source couldn't be read to its end: rolled back.
    Unreadable(Box<str>),
}

/// How the steps inside the transaction ended.
enum Ended {
    Report(Report),
    Stopped,
    Unreadable(Box<str>),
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

/// The temporary tables: the records as text, with each record's place
/// in the file, and the rejected.
fn tables_sql(plan: &Plan<'_>) -> String {
    let columns = (0..plan.columns.len()).fold(String::new(), |mut out, i| {
        write!(out, ", c{i} text").ok();
        out
    });
    format!(
        "CREATE TEMP TABLE sqz_import (line int, ord bigint{columns}) ON COMMIT DROP;
         CREATE TEMP TABLE sqz_import_errors (line int, col int, message text, code text) ON COMMIT DROP;"
    )
}

/// Begins the import's transaction. The server is told to check every
/// second, while a statement runs, that the app is still there: an app
/// that quits or crashes mid-import would otherwise leave the server
/// working, and holding its locks, until the statement ends (a wait on a
/// row another session holds, for as long as that session holds it).
/// For this transaction only. A server that can't check on its platform
/// refuses the setting; the import goes on without it.
const BEGIN_SQL: &str = "BEGIN;
    DO $sqz$ BEGIN
        PERFORM set_config('client_connection_check_interval', '1000', true);
    EXCEPTION WHEN OTHERS THEN NULL;
    END $sqz$;";

/// Streams the records into the temporary table.
const COPY_SQL: &str = "COPY pg_temp.sqz_import FROM STDIN";

/// A batch as `COPY`'s text format: a line a record, fields split by
/// tabs, `\\N` for NULL. `ord` is the first record's place.
fn copy_rows(plan: &Plan<'_>, records: &[Record], ord: u64) -> Vec<u8> {
    let size = records.iter().map(Record::size).sum::<usize>();
    let mut out = Vec::with_capacity(size + records.len() * 24);
    for (n, record) in records.iter().enumerate() {
        let place = ord + u64::try_from(n).unwrap_or(u64::MAX);
        out.extend_from_slice(format!("{}\t{place}", record.line).as_bytes());
        for column in plan.columns {
            out.push(b'\t');
            // An empty field is NULL.
            match record.get(column.file).filter(|v| !v.is_empty()) {
                Some(value) => {
                    for &b in value.as_bytes() {
                        match b {
                            b'\\' => out.extend_from_slice(b"\\\\"),
                            b'\t' => out.extend_from_slice(b"\\t"),
                            b'\n' => out.extend_from_slice(b"\\n"),
                            b'\r' => out.extend_from_slice(b"\\r"),
                            b => out.push(b),
                        }
                    }
                }
                None => out.extend_from_slice(b"\\N"),
            }
        }
        out.push(b'\n');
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

/// What a record whose key is already in the table does: update that
/// row, or (when every column is the key) nothing. Without a key, or
/// with it unmapped, there is no conflict to meet.
fn conflict_sql(plan: &Plan<'_>) -> String {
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
    match (keyed, rest.is_empty()) {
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
    }
}

/// The function that tries the next chunk of records: in one statement,
/// or (when that fails) each in its own subtransaction. It answers the
/// chunk's last line (`NULL` when none are left), how many it tried, and
/// how many went in as new rows and as updates.
fn chunk_function(plan: &Plan<'_>) -> String {
    let relation = format!("{}.{}", name(plan.schema), name(plan.table));
    let names: Vec<String> = plan.columns.iter().map(|c| name(c.name)).collect();
    let values: Vec<String> = plan
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("sqz_r.c{i}::{}", unmodified(c.type_name)))
        .collect();
    let conflict = conflict_sql(plan);
    // Which value failed to cast: each is tried alone, after the fact.
    let casts = plan.columns.iter().enumerate().fold(String::new(), |mut out, (i, c)| {
        write!(
            out,
            "\n        IF sqz_at IS NULL THEN BEGIN PERFORM sqz_r.c{i}::{}; EXCEPTION WHEN others THEN sqz_at := {i}; END; END IF;",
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
        "CREATE OR REPLACE FUNCTION pg_temp.sqz_import_rows(sqz_after int, sqz_n int,
    OUT sqz_upto int, OUT sqz_tried int, OUT sqz_inserted bigint, OUT sqz_updated bigint)
LANGUAGE plpgsql AS $sqz_import$
#variable_conflict use_column
DECLARE sqz_r record; sqz_fresh boolean; sqz_m text; sqz_c text; sqz_col text; sqz_at int;
BEGIN
  sqz_inserted := 0; sqz_updated := 0;
  SELECT max(s.line), count(*) INTO sqz_upto, sqz_tried
    FROM (SELECT t.line FROM pg_temp.sqz_import t WHERE t.line > sqz_after ORDER BY t.line LIMIT sqz_n) s;
  IF sqz_upto IS NULL THEN RETURN; END IF;
  BEGIN
    WITH sqz_done AS (
      INSERT INTO {relation} ({names})
      SELECT {values} FROM pg_temp.sqz_import sqz_r
      WHERE sqz_r.line > sqz_after AND sqz_r.line <= sqz_upto
        AND NOT EXISTS (SELECT 1 FROM pg_temp.sqz_import_errors e WHERE e.line = sqz_r.line)
      ORDER BY sqz_r.line{conflict} RETURNING (xmax = 0) AS sqz_new)
    SELECT count(*) FILTER (WHERE sqz_done.sqz_new), count(*) FILTER (WHERE NOT sqz_done.sqz_new)
      INTO sqz_inserted, sqz_updated FROM sqz_done;
    RETURN;
  EXCEPTION WHEN others THEN
    sqz_inserted := 0; sqz_updated := 0;
  END;
  FOR sqz_r IN SELECT t.* FROM pg_temp.sqz_import t
           WHERE t.line > sqz_after AND t.line <= sqz_upto
             AND NOT EXISTS (SELECT 1 FROM pg_temp.sqz_import_errors e WHERE e.line = t.line)
           ORDER BY t.line LOOP
    BEGIN
      sqz_fresh := NULL;
      INSERT INTO {relation} ({names}) VALUES ({values}){conflict} RETURNING (xmax = 0) INTO sqz_fresh;
      IF sqz_fresh THEN
        sqz_inserted := sqz_inserted + 1;
      ELSIF NOT sqz_fresh THEN
        sqz_updated := sqz_updated + 1;
      END IF;
    EXCEPTION WHEN others THEN
      GET STACKED DIAGNOSTICS sqz_m = MESSAGE_TEXT, sqz_c = RETURNED_SQLSTATE, sqz_col = COLUMN_NAME;
      sqz_at := NULL;
      IF sqz_c LIKE '22%' THEN{casts}
      ELSIF sqz_col <> '' THEN
        sqz_at := CASE sqz_col{when} END;
      END IF;
      INSERT INTO pg_temp.sqz_import_errors VALUES (sqz_r.line, sqz_at, left(sqz_m, {SHOWN_CHARS}), sqz_c);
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

/// The value in a rejected record's column, cut short.
fn value_sql(plan: &Plan<'_>) -> String {
    let when = (0..plan.columns.len()).fold(String::new(), |mut out, i| {
        write!(out, " WHEN {i} THEN t.c{i}").ok();
        out
    });
    if when.is_empty() {
        "NULL".to_owned()
    } else {
        format!("left(CASE e.col{when} END, {SHOWN_CHARS})")
    }
}

impl Server {
    /// Imports the records `source` gives as `plan` says, or with
    /// `commit` false only checks what it would do (and changes nothing).
    /// `progress` hears how far it has got; when it answers `false` the
    /// import stops and nothing is written.
    ///
    /// # Errors
    /// When the connection fails or the import itself can't be set up
    /// (no right to make temporary tables, a type that doesn't exist).
    pub async fn import(
        &mut self,
        plan: &Plan<'_>,
        source: &mut (impl Source + Send),
        progress: &mut (impl FnMut(Progress) -> bool + Send),
        commit: bool,
    ) -> Result<Imported> {
        if self.in_transaction {
            return Ok(Imported::InTransaction);
        }
        self.close_rows().await?;
        self.client.batch_execute(BEGIN_SQL).await?;
        let ended = self.import_each(plan, source, progress).await;
        let end = match &ended {
            Ok(Ended::Report(_)) if commit => "COMMIT",
            _ => "ROLLBACK",
        };
        match ended {
            Ok(ended) => {
                self.client.batch_execute(end).await?;
                Ok(match ended {
                    Ended::Report(report) => Imported::Done(report),
                    Ended::Stopped => Imported::Stopped,
                    Ended::Unreadable(why) => Imported::Unreadable(why),
                })
            }
            Err(error) => {
                // The transaction is aborted or the connection gone; the
                // statement's own error is what to report.
                self.client.batch_execute("ROLLBACK").await.ok();
                Err(error)
            }
        }
    }

    async fn import_each(
        &self,
        plan: &Plan<'_>,
        source: &mut (impl Source + Send),
        progress: &mut (impl FnMut(Progress) -> bool + Send),
    ) -> Result<Ended> {
        if plan.create {
            self.client.batch_execute(&create_sql(plan)).await?;
        }
        self.client.batch_execute(&tables_sql(plan)).await?;
        // Leaving early drops the stream unfinished: the server is told
        // the copy failed, and the transaction is rolled back.
        let mut copy = pin!(self.client.copy_in::<_, VecDeque<u8>>(COPY_SQL).await?);
        let mut sent: u64 = 0;
        while let Some(batch) = source.next().await {
            let records = match batch {
                Ok(records) => records,
                Err(why) => return Ok(Ended::Unreadable(why)),
            };
            if records.is_empty() {
                continue;
            }
            poll_fn(|cx| copy.as_mut().poll_ready(cx)).await?;
            // The batch's bytes move into the stream, not copied.
            copy.as_mut()
                .start_send(VecDeque::from(copy_rows(plan, &records, sent)))?;
            poll_fn(|cx| copy.as_mut().poll_flush(cx)).await?;
            sent += u64::try_from(records.len()).unwrap_or(u64::MAX);
            if !progress(Progress::Sent(sent)) {
                return Ok(Ended::Stopped);
            }
        }
        copy.as_mut().finish().await?;
        // The planner knows nothing of a temporary table until told.
        let mut prepare =
            String::from("CREATE INDEX ON pg_temp.sqz_import (line); ANALYZE pg_temp.sqz_import;");
        if let Some(duplicates) = duplicates_sql(plan) {
            prepare.push_str(&duplicates);
            prepare.push(';');
        }
        prepare.push_str("CREATE INDEX ON pg_temp.sqz_import_errors (line);");
        prepare.push_str(&chunk_function(plan));
        self.client.batch_execute(&prepare).await?;
        let (mut inserted, mut updated, mut done, mut after) = (0_u64, 0_u64, 0_u64, 0_i64);
        loop {
            let messages = self
                .client
                .simple_query(&format!(
                    "SELECT * FROM pg_temp.sqz_import_rows({after}, {CHUNK})"
                ))
                .await?;
            let unexpected = || Error::Unexpected("the import's counts didn't come back".into());
            let row = rows(&messages).next().ok_or_else(unexpected)?;
            let Some(upto) = number::<i64>(row, 0) else {
                break;
            };
            after = upto;
            done += number::<u64>(row, 1).ok_or_else(unexpected)?;
            inserted += number::<u64>(row, 2).ok_or_else(unexpected)?;
            updated += number::<u64>(row, 3).ok_or_else(unexpected)?;
            if !progress(Progress::Tried { done, of: sent }) {
                return Ok(Ended::Stopped);
            }
        }
        let messages = self
            .client
            .simple_query(&format!(
                "DROP FUNCTION pg_temp.sqz_import_rows(int, int);
                 SELECT e.line, e.col, e.message, e.code, {value}
                   FROM pg_temp.sqz_import_errors e JOIN pg_temp.sqz_import t USING (line)
                   ORDER BY e.line LIMIT {SHOWN};
                 SELECT min(line), max(line) FROM (
                   SELECT e.line, t.ord - row_number() OVER (ORDER BY e.line) AS run
                   FROM pg_temp.sqz_import_errors e JOIN pg_temp.sqz_import t USING (line)) s
                   GROUP BY run ORDER BY 1;
                 SELECT code, col, count(*) FROM pg_temp.sqz_import_errors GROUP BY code, col ORDER BY count(*) DESC, code",
                value = value_sql(plan),
            ))
            .await?;
        // The statements' rows, told apart by where each completes.
        let mut parts = messages
            .split(|m| matches!(m, SimpleQueryMessage::CommandComplete(_)))
            .skip(1);
        let rejected = rows(parts.next().unwrap_or_default())
            .filter_map(|row| {
                Some(Rejected {
                    line: number(row, 0)?,
                    column: number(row, 1),
                    message: row.get(2)?.into(),
                    code: row.get(3)?.into(),
                    value: row.get(4).map(Box::from),
                })
            })
            .collect();
        let runs = rows(parts.next().unwrap_or_default())
            .filter_map(|row| Some((number(row, 0)?, number(row, 1)?)))
            .collect();
        let kinds: Vec<(Box<str>, Option<usize>, u64)> = rows(parts.next().unwrap_or_default())
            .filter_map(|row| Some((row.get(0)?.into(), number(row, 1), number(row, 2)?)))
            .collect();
        Ok(Ended::Report(Report {
            inserted,
            updated,
            rejected,
            failed: kinds.iter().map(|(_, _, n)| n).sum(),
            runs,
            kinds,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Column, Plan, chunk_function, copy_rows, duplicates_sql};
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
        let records = [
            Record::new(4).with("it's").with("x").with(""),
            Record::new(6).with("a\\b"),
        ];
        let rows = copy_rows(&plan(&["code"]), &records, 10);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "4\t10\tit's\t\\N\n6\t11\ta\\\\b\t\\N\n"
        );
        // Tabs and line ends inside a value are escaped, not split on.
        let rows = copy_rows(&plan(&["code"]), &[Record::new(2).with("a\tb\r\nc")], 0);
        assert_eq!(
            String::from_utf8(rows).unwrap(),
            "2\t0\ta\\tb\\r\\nc\t\\N\n"
        );
    }

    #[test]
    fn rejected_runs_answer_whether_a_line_was() {
        let report = super::Report {
            runs: vec![(3, 3), (7, 12)],
            ..super::Report::default()
        };
        let rejected: Vec<u32> = (1..15).filter(|l| report.rejects(*l)).collect();
        assert_eq!(rejected, [3, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn a_keyed_import_updates_and_sets_aside_repeats() {
        let block = chunk_function(&plan(&["code"]));
        assert!(
            block.contains(
                "INSERT INTO shop.promotions (code, \"Percent\") VALUES (sqz_r.c0::text, sqz_r.c1::integer) \
                 ON CONFLICT (code) DO UPDATE SET \"Percent\" = EXCLUDED.\"Percent\" RETURNING"
            ),
            "{block}"
        );
        assert!(block.contains("CASE sqz_col WHEN 'code' THEN 0 WHEN 'Percent' THEN 1 END"));
        assert!(duplicates_sql(&plan(&["code"])).is_some_and(|s| s.contains("PARTITION BY c0")));
        // Without a key, or with it unmapped, every record is new.
        assert!(!chunk_function(&plan(&[])).contains("ON CONFLICT"));
        assert!(!chunk_function(&plan(&["id"])).contains("ON CONFLICT"));
        assert!(duplicates_sql(&plan(&["id"])).is_none());
    }
}
