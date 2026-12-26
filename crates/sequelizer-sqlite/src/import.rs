//! Importing a file's records into a table, so one bad row never stops the
//! others and each says what was wrong with it.
//!
//! The records go in one after another inside a transaction, which is
//! quick here: there is no server to go to and back. One that breaks a
//! rule is refused by `SQLite` alone and the rest go on. `SQLite` would
//! keep words in a column of numbers, so a value that isn't of its
//! column's type is refused before it is sent. A check does all of it and
//! rolls back.

use rusqlite::types::Value;
use rusqlite::{ErrorCode, OptionalExtension as _, Statement, params_from_iter};
use sequelizer_engine::filter::Family;
pub use sequelizer_engine::import::{Column, Plan, Source};
use sequelizer_engine::import::{Imported, Kind, Progress, Record, Rejected, Report, SHOWN};

use crate::rows::{is_day, is_time};
use crate::sql::{Affinity, name};
use crate::{Error, Result, Sqlite};

/// The type a new table's column is made with, for what its values look
/// like: the ones other tools expect, though `SQLite` keeps a time as text.
#[must_use]
pub const fn type_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer | Kind::BigInteger => "INTEGER",
        Kind::Decimal => "REAL",
        Kind::Boolean => "BOOLEAN",
        Kind::Date => "DATE",
        Kind::Timestamp => "DATETIME",
        Kind::Text => "TEXT",
    }
}

/// Whether a column of `type_name` takes values that look like `kind`
/// (text takes anything; a number column takes no words).
#[must_use]
pub fn may_hold(type_name: &str, kind: Kind) -> bool {
    let family = Family::of(type_name);
    let any = matches!(Affinity::of(type_name), Affinity::Text | Affinity::AsGiven);
    any || match kind {
        Kind::Text => !matches!(family, Family::Number | Family::Time | Family::Boolean),
        // A time may be kept as seconds.
        Kind::Integer | Kind::BigInteger => {
            matches!(family, Family::Number | Family::Time | Family::Boolean)
        }
        Kind::Decimal => family == Family::Number && Affinity::of(type_name) != Affinity::Integer,
        Kind::Boolean => family == Family::Boolean,
        Kind::Date | Kind::Timestamp => family == Family::Time,
    }
}

/// The codes every engine's import uses for these.
const REPEATED: &str = "23505";
const POINTS_NOWHERE: &str = "23503";
const NOT_ONE: &str = "22P02";
const BAD_DATE: &str = "22007";

/// What a field is to be kept as; `None` where it isn't of its column's
/// type.
fn value(field: &str, type_name: &str) -> Option<Value> {
    let trimmed = field.trim();
    let as_text = || Value::Text(field.to_owned());
    match Family::of(type_name) {
        Family::Number => number(trimmed),
        Family::Boolean => match trimmed.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" | "y" => Some(Value::Integer(1)),
            "0" | "false" | "f" | "no" | "n" => Some(Value::Integer(0)),
            _ => None,
        },
        Family::Time => {
            if is_day(trimmed) || is_time(trimmed) {
                Some(Value::Text(trimmed.to_owned()))
            } else {
                number(trimmed)
            }
        }
        _ => Some(as_text()),
    }
}

fn number(text: &str) -> Option<Value> {
    if let Ok(whole) = text.parse::<i64>() {
        return Some(Value::Integer(whole));
    }
    // `inf` and `nan` are numbers to Rust alone.
    text.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
        .then(|| text.parse::<f64>().ok().map(Value::Real))?
}

/// Whether records whose key is there already change that row.
fn updates(plan: &Plan<'_>) -> bool {
    let mapped = |key: &&str| plan.columns.iter().any(|column| *column.name == **key);
    !plan.create && !plan.key.is_empty() && plan.key.iter().all(mapped)
}

fn insert_sql(plan: &Plan<'_>) -> String {
    let names: Vec<String> = plan.columns.iter().map(|c| name(c.name)).collect();
    let places: Vec<String> = (1..=names.len()).map(|at| format!("?{at}")).collect();
    let conflict = if updates(plan) {
        on_conflict(plan)
    } else {
        String::new()
    };
    format!(
        "INSERT INTO {} ({}) VALUES ({}){conflict}",
        name(plan.table),
        names.join(", "),
        places.join(", ")
    )
}

fn on_conflict(plan: &Plan<'_>) -> String {
    let key: Vec<String> = plan.key.iter().map(|column| name(column)).collect();
    let set: Vec<String> = plan
        .columns
        .iter()
        .filter(|c| !plan.key.contains(&c.name))
        .map(|column| format!("{0} = excluded.{0}", name(column.name)))
        .collect();
    let does = if set.is_empty() {
        "NOTHING".to_owned()
    } else {
        format!("UPDATE SET {}", set.join(", "))
    };
    format!(" ON CONFLICT ({}) DO {does}", key.join(", "))
}

/// What came of the records so far.
#[derive(Default)]
struct Tally {
    report: Report,
    /// The place of the last record refused, for runs of them.
    last: Option<u64>,
}

impl Tally {
    fn refuse(&mut self, at: u64, rejected: Rejected) {
        self.report.failed += 1;
        let next = self.last.is_some_and(|last| last + 1 == at);
        match self.report.runs.last_mut() {
            Some(run) if next => run.1 = rejected.line,
            _ => self.report.runs.push((rejected.line, rejected.line)),
        }
        self.last = Some(at);
        let same = |kind: &&mut (Box<str>, Option<usize>, u64)| {
            kind.0 == rejected.code && kind.1 == rejected.column
        };
        match self.report.kinds.iter_mut().find(same) {
            Some(kind) => kind.2 += 1,
            // The code is told with the record too.
            None => self
                .report
                .kinds
                .push((rejected.code.clone(), rejected.column, 1)),
        }
        if self.report.rejected.len() < SHOWN {
            self.report.rejected.push(rejected);
        }
    }

    fn done(mut self) -> Report {
        self.report
            .kinds
            .sort_by(|a, b| (b.2, &a.0, a.1).cmp(&(a.2, &b.0, b.1)));
        self.report
    }
}

/// The statements an import runs for each record.
struct Each<'c> {
    insert: Statement<'c>,
    /// For records that may change a row: whether one is there, and
    /// whether the file had the key before.
    keyed: Option<(Statement<'c>, Statement<'c>)>,
}

impl Sqlite {
    /// Imports `source`'s records as `plan` says, telling `progress` how
    /// far it has got; it stops, leaving nothing, once that says `false`.
    /// Without `commit` it is only checked.
    pub fn import(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
        commit: bool,
    ) -> Result<Imported> {
        if self.transaction().is_open() {
            return Ok(Imported::InTransaction);
        }
        self.person.execute_batch("BEGIN IMMEDIATE")?;
        let imported = self.import_each(plan, source, progress);
        let kept = commit && matches!(imported, Ok(Imported::Done(_)));
        if kept {
            if let Err(error) = self.person.execute_batch("COMMIT") {
                self.roll_back();
                return Err(error.into());
            }
        } else {
            self.roll_back();
        }
        // The session's own, and gone with it if this fails.
        self.person
            .execute_batch(&format!("DROP TABLE IF EXISTS {MET}"))
            .ok();
        imported
    }

    fn import_each(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<Imported> {
        if plan.create {
            let columns: Vec<String> = plan
                .columns
                .iter()
                .map(|column| format!("{} {}", name(column.name), column.type_name))
                .collect();
            self.person.execute_batch(&format!(
                "CREATE TABLE {} ({})",
                name(plan.table),
                columns.join(", ")
            ))?;
        }
        let mut each = self.each(plan)?;
        let mut tally = Tally::default();
        let mut sent = 0_u64;
        while let Some(batch) = source() {
            let records = match batch {
                Ok(records) => records,
                Err(why) => return Ok(Imported::Unreadable(why)),
            };
            for record in &records {
                self.put(plan, &mut each, record, sent, &mut tally)?;
                sent += 1;
            }
            if !progress(Progress::Sent(sent)) {
                return Ok(Imported::Stopped);
            }
        }
        if !progress(Progress::Tried {
            done: sent,
            of: sent,
        }) {
            return Ok(Imported::Stopped);
        }
        Ok(Imported::Done(tally.done()))
    }

    fn each(&self, plan: &Plan<'_>) -> Result<Each<'_>> {
        let insert = self.person.prepare(&insert_sql(plan))?;
        if !updates(plan) {
            return Ok(Each {
                insert,
                keyed: None,
            });
        }
        let tests: Vec<String> = plan
            .key
            .iter()
            .enumerate()
            .map(|(at, column)| format!("{} = ?{}", name(column), at + 1))
            .collect();
        let there = format!(
            "SELECT 1 FROM {} WHERE {}",
            name(plan.table),
            tests.join(" AND ")
        );
        self.person.execute_batch(&format!(
            "CREATE TEMP TABLE IF NOT EXISTS {MET} (key TEXT PRIMARY KEY) WITHOUT ROWID; \
             DELETE FROM {MET}"
        ))?;
        Ok(Each {
            insert,
            keyed: Some((
                self.person.prepare(&there)?,
                self.person
                    .prepare(&format!("INSERT OR IGNORE INTO {MET} VALUES (?1)"))?,
            )),
        })
    }

    /// One record in, or set aside with why. An error is one that ends the
    /// whole import.
    fn put(
        &self,
        plan: &Plan<'_>,
        each: &mut Each<'_>,
        record: &Record,
        at: u64,
        tally: &mut Tally,
    ) -> Result<()> {
        let field = |column: &Column<'_>| record.get(column.file).filter(|v| !v.is_empty());
        let shown = |column: Option<usize>| {
            let text = field(plan.columns.get(column?)?)?;
            Some(text.chars().take(200).collect::<String>().into())
        };
        let mut refuse = |column: Option<usize>, code: &str, message: Box<str>| {
            tally.refuse(
                at,
                Rejected {
                    line: record.line,
                    column,
                    value: shown(column),
                    message,
                    code: code.into(),
                },
            );
        };
        let mut values = Vec::with_capacity(plan.columns.len());
        for (i, column) in plan.columns.iter().enumerate() {
            let kept = match field(column) {
                // An empty field is NULL.
                None => Some(Value::Null),
                Some(text) => value(text, column.type_name),
            };
            let Some(kept) = kept else {
                let type_name = column.type_name;
                let text = shown(Some(i)).unwrap_or_default();
                let code = if Family::of(type_name) == Family::Time {
                    BAD_DATE
                } else {
                    NOT_ONE
                };
                let why = format!("\"{text}\" can't be read as {type_name}");
                refuse(Some(i), code, why.into());
                return Ok(());
            };
            values.push(kept);
        }
        let mut is_there = false;
        if let Some((there, met)) = &mut each.keyed {
            let key: Vec<&Value> = plan
                .key
                .iter()
                .filter_map(|key| plan.columns.iter().position(|c| *c.name == **key))
                .filter_map(|at| values.get(at))
                .collect();
            // Every value apart from the next, whatever is in it.
            if met.execute([format!("{key:?}")])? == 0 {
                refuse(None, REPEATED, "the same key as another row".into());
                return Ok(());
            }
            is_there = there
                .query_row(params_from_iter(key), |_| Ok(()))
                .optional()?
                .is_some();
        }
        match each.insert.execute(params_from_iter(&values)) {
            Ok(_) if is_there => tally.report.updated += 1,
            Ok(_) => tally.report.inserted += 1,
            Err(error) => {
                let (column, code, message) = self.broken(plan, error.into())?;
                refuse(column, code, message);
            }
        }
        Ok(())
    }

    /// Which rule a record broke; the error itself where it isn't about
    /// the record.
    fn broken(
        &self,
        plan: &Plan<'_>,
        error: Error,
    ) -> Result<(Option<usize>, &'static str, Box<str>)> {
        // A table may say that a broken rule undoes everything.
        let (
            true,
            Error::Engine {
                code: ErrorCode::ConstraintViolation,
                extended,
                message,
                ..
            },
        ) = (!self.person.is_autocommit(), &error)
        else {
            return Err(error);
        };
        // "NOT NULL constraint failed: orders.total"
        let named = message
            .rsplit_once(": ")
            .map(|(_, on)| on.rsplit_once('.').map_or(on, |(_, column)| column));
        let column = plan
            .columns
            .iter()
            .position(|column| Some(column.name) == named);
        Ok(match extended & 0xff00 {
            NOT_NULL => (column, "23502", "the column takes no empty value".into()),
            CHECK => (None, "23514", message.clone()),
            FOREIGN_KEY => (
                None,
                POINTS_NOWHERE,
                "it points at a row that isn't there".into(),
            ),
            UNIQUE | PRIMARY_KEY | ROW_ID => {
                (column, REPEATED, "the same key as another row".into())
            }
            DATA_TYPE => (column, NOT_ONE, message.clone()),
            _ => (column, "23000", message.clone()),
        })
    }
}

/// The keys met so far in the file.
const MET: &str = "temp.sqz_import_met";

/// Which rule was broken, in the second byte of `SQLite`'s code
/// (<https://sqlite.org/rescode.html>).
const CHECK: i32 = 1 << 8;
const FOREIGN_KEY: i32 = 3 << 8;
const NOT_NULL: i32 = 5 << 8;
const PRIMARY_KEY: i32 = 6 << 8;
const UNIQUE: i32 = 8 << 8;
const ROW_ID: i32 = 10 << 8;
const DATA_TYPE: i32 = 12 << 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_kept_as_its_columns_type_or_refused() {
        assert_eq!(value("12", "INTEGER"), Some(Value::Integer(12)));
        assert_eq!(value(" 1.5 ", "DECIMAL(10,2)"), Some(Value::Real(1.5)));
        for bad in ["twelve", "inf", "nan", "1,5"] {
            assert_eq!(value(bad, "REAL"), None, "{bad}");
        }
        assert_eq!(value("yes", "BOOLEAN"), Some(Value::Integer(1)));
        assert_eq!(value("31/01/2026", "DATE"), None);
        assert_eq!(
            value("2026-01-31T10:00", "DATETIME"),
            Some(Value::Text("2026-01-31T10:00".into()))
        );
        assert_eq!(value(" a ", "TEXT"), Some(Value::Text(" a ".into())));
    }

    #[test]
    fn a_column_takes_what_fits_it() {
        assert!(may_hold("VARCHAR(20)", Kind::Decimal) && may_hold("ANY", Kind::Text));
        assert!(!may_hold("INTEGER", Kind::Decimal) && !may_hold("INTEGER", Kind::Text));
        assert!(may_hold("DATETIME", Kind::Date) && may_hold("DATETIME", Kind::Integer));
    }
}
