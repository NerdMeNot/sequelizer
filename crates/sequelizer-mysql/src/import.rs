//! Importing a file's records, so one bad row never stops the others and
//! each says what was wrong with it, in few trips.
//!
//! Records go in many to a statement, all in one transaction, on a session
//! that refuses what a column can't hold instead of bending it. Where one
//! breaks a rule the server undoes that statement alone, and halves of it
//! are sent until the record is known. A check does all of it and rolls
//! back; a table it would make is a temporary one then, as making a table
//! can't be rolled back here.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use sequelizer_context::ask::Day;
use sequelizer_engine::filter::Family;
pub use sequelizer_engine::import::{Column, Plan, Source};
use sequelizer_engine::import::{Imported, Kind, Progress, Record, Rejected, Tally, key_of};

use crate::line::Line;
use crate::rows::number;
use crate::sql::{Holds, literal, name, whole_table, written};
use crate::{Error, MAIN, MySql, Result, refused};

/// Records in one statement, and how long it may get: well under what
/// either server takes at once.
const TOGETHER: usize = 1_000;
const BYTES: usize = 1024 * 1024;

/// Refuses what doesn't fit, and keeps a nought where one is given.
pub(crate) const STRICT: &str = "SET SESSION sql_mode = \
     'STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE,NO_AUTO_VALUE_ON_ZERO'";

/// The type a new table's column is made with, for what its values look
/// like.
#[must_use]
pub const fn type_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "INT",
        Kind::BigInteger => "BIGINT",
        // DECIMAL would round to a number of places nobody chose.
        Kind::Decimal => "DOUBLE",
        Kind::Boolean => "BOOLEAN",
        Kind::Date => "DATE",
        Kind::Timestamp => "DATETIME(6)",
        Kind::Text => "TEXT",
    }
}

fn is_whole(type_name: &str) -> bool {
    let base = type_name.split(['(', ' ']).next().unwrap_or_default();
    let base = base.to_ascii_lowercase();
    base.ends_with("int") || matches!(&*base, "integer" | "year" | "bit")
}

fn is_flag(type_name: &str) -> bool {
    let type_name = type_name.to_ascii_lowercase();
    type_name.starts_with("tinyint(1)") || type_name.starts_with("bool")
}

/// Whether a column of `type_name` takes values that look like `kind`
/// (text takes anything; a number column takes no words).
#[must_use]
pub fn may_hold(type_name: &str, kind: Kind) -> bool {
    let family = Family::of(type_name);
    match family {
        Family::Number => match kind {
            Kind::Integer | Kind::BigInteger => true,
            Kind::Decimal => !is_whole(type_name),
            Kind::Boolean => is_flag(type_name),
            _ => false,
        },
        Family::Time => matches!(kind, Kind::Date | Kind::Timestamp),
        Family::Boolean => matches!(kind, Kind::Boolean | Kind::Integer),
        _ => true,
    }
}

/// The codes every engine's import uses for these.
const REPEATED: &str = "23505";
const POINTS_NOWHERE: &str = "23503";
const NOT_NULL: &str = "23502";
const CHECK: &str = "23514";
const NOT_ONE: &str = "22P02";
const BAD_DATE: &str = "22007";

/// `2026-01-31T10:00:00.5Z` in its parts: the day and time as a server
/// reads them, and how far from UTC.
fn zoned(text: &str) -> Option<(String, String)> {
    let (day, rest) = text.split_once(['T', ' '])?;
    let mut parts = day.splitn(3, '-').map(|part| part.parse::<u8>().ok());
    let year = day.split('-').next()?.parse().ok()?;
    parts.next();
    Day::new(year, parts.next()??, parts.next()??)?;
    let (time, zone) = if let Some(time) = rest.strip_suffix(['Z', 'z']) {
        (time, "+00:00".to_owned())
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (time, zone) = rest.split_at_checked(at)?;
        let digits: String = zone.chars().filter(char::is_ascii_digit).collect();
        let whole = match digits.len() {
            2 => format!("{digits}00"),
            4 => digits,
            _ => return None,
        };
        let (hours, minutes) = whole.split_at_checked(2)?;
        (
            time.trim_end(),
            format!("{}{hours}:{minutes}", zone.get(..1)?),
        )
    };
    let is_time = time.split(':').count() >= 2
        && time
            .splitn(3, ':')
            .zip([24.0, 60.0, 60.0])
            .all(|(part, most)| part.parse::<f64>().is_ok_and(|n| (0.0..most).contains(&n)));
    is_time.then(|| (format!("{day} {time}"), zone))
}

/// What a field is written as; `None` where it isn't of its column's type
/// and the server would take it for something else.
fn value(field: &str, type_name: &str) -> Option<String> {
    let trimmed = field.trim();
    if is_flag(type_name) {
        let flag = match trimmed.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" | "y" => "1",
            "0" | "false" | "f" | "no" | "n" => "0",
            other => other.parse::<i8>().ok().map(|_| trimmed)?,
        };
        return Some(flag.to_owned());
    }
    match Holds::of(type_name) {
        // It would round 1.5 without a word.
        Holds::Exact if is_whole(type_name) => trimmed.parse::<i128>().ok().map(|n| n.to_string()),
        Holds::Exact | Holds::Near => trimmed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|_| literal(trimmed)),
        Holds::Other if type_name.to_ascii_lowercase().starts_with(['d', 't']) => {
            let zone = zoned(trimmed);
            let is_moment = type_name.to_ascii_lowercase().starts_with("timestamp");
            Some(match zone {
                // A moment is kept as one; anything else as it was in UTC.
                Some((at, zone)) => format!(
                    "CONVERT_TZ({}, '{zone}', {})",
                    literal(&at),
                    if is_moment {
                        "@@SESSION.time_zone"
                    } else {
                        "'+00:00'"
                    }
                ),
                None => literal(trimmed),
            })
        }
        _ => Some(written(Some(field), type_name)),
    }
}

/// Whether records whose key is there already change that row.
fn updates(plan: &Plan<'_>) -> bool {
    let mapped = |key: &&str| plan.columns.iter().any(|column| *column.name == **key);
    !plan.create && !plan.key.is_empty() && plan.key.iter().all(mapped)
}

fn create_sql(plan: &Plan<'_>, for_now: bool) -> String {
    let columns: Vec<String> = plan
        .columns
        .iter()
        .map(|column| format!("{} {}", name(column.name), column.type_name))
        .collect();
    let kind = if for_now { "TEMPORARY TABLE" } else { "TABLE" };
    format!(
        "CREATE {kind} {} ({}) DEFAULT CHARACTER SET utf8mb4",
        whole_table(plan.schema, plan.table),
        columns.join(", ")
    )
}

/// A record on its way, its values as SQL.
struct Sent<'r> {
    at: u64,
    record: &'r Record,
    values: Vec<String>,
}

/// What an import has met so far.
struct State<'p> {
    plan: &'p Plan<'p>,
    tally: Tally,
    /// The keys met in the file, each as two hashes: text of any length
    /// takes 16 bytes.
    met: HashSet<(u64, u64)>,
    sent: u64,
}

impl MySql {
    /// Whether a table's rows can't be put back: its storage engine keeps
    /// each change as it comes.
    pub(crate) fn keeps_at_once(&self, table: &str) -> Result<bool> {
        let rows = self.side.rows(&format!(
            "SELECT e.TRANSACTIONS FROM information_schema.TABLES t \
             JOIN information_schema.ENGINES e ON e.ENGINE = t.ENGINE \
             WHERE t.TABLE_SCHEMA = DATABASE() AND t.TABLE_NAME = {}",
            literal(table)
        ))?;
        Ok(rows
            .first()
            .is_some_and(|row| row.first().and_then(Option::as_deref) != Some("YES")))
    }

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
        if self.person.is_open() {
            return Ok(Imported::InTransaction);
        }
        if !plan.create && self.keeps_at_once(plan.table)? {
            return Err(refused(format!(
                "{} is kept by a storage engine without transactions, so a file couldn't be tried \
                 or taken back. ALTER TABLE … ENGINE = InnoDB changes that",
                plan.table
            )));
        }
        let line = self.another()?;
        line.run(STRICT)?;
        if plan.create {
            // A temporary one would hide the table that has the name.
            let there = line.rows(&format!(
                "SELECT COUNT(*) FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {}",
                literal(plan.table)
            ))?;
            if number(&there).is_some_and(|n| n > 0) {
                return Err(refused(format!("a table {} is there already", plan.table)));
            }
            line.run(&create_sql(plan, !commit))?;
        }
        line.run("START TRANSACTION")?;
        let imported = import_each(&line, plan, source, progress);
        if commit && matches!(imported, Ok(Imported::Done(_))) {
            line.run("COMMIT")?;
            return imported;
        }
        // Gone with the session, were it lost.
        line.run("ROLLBACK").ok();
        if plan.create && commit {
            let made = whole_table(MAIN, plan.table);
            self.person
                .run(&format!("DROP TABLE IF EXISTS {made}"))
                .ok();
        }
        imported
    }
}

fn import_each(
    line: &Line,
    plan: &Plan<'_>,
    source: &mut Source<'_>,
    progress: &mut dyn FnMut(Progress) -> bool,
) -> Result<Imported> {
    let mut state = State {
        plan,
        tally: Tally::default(),
        met: HashSet::new(),
        sent: 0,
    };
    while let Some(batch) = source() {
        let records = match batch {
            Ok(records) => records,
            Err(why) => return Ok(Imported::Unreadable(why)),
        };
        let mut good = state.good(&records).into_iter().peekable();
        while good.peek().is_some() {
            let mut bytes = 0;
            let mut together = Vec::new();
            while let Some(next) = good.peek() {
                bytes += next.values.iter().map(String::len).sum::<usize>();
                if !together.is_empty() && (bytes > BYTES || together.len() >= TOGETHER) {
                    break;
                }
                together.extend(good.next());
            }
            state.put(line, &together)?;
            if !progress(Progress::Sent(state.sent)) {
                return Ok(Imported::Stopped);
            }
        }
    }
    let tried = Progress::Tried {
        done: state.sent,
        of: state.sent,
    };
    if !progress(tried) {
        return Ok(Imported::Stopped);
    }
    Ok(Imported::Done(state.tally.done()))
}

impl State<'_> {
    /// The records that may go in, the others set aside.
    fn good<'r>(&mut self, records: &'r [Record]) -> Vec<Sent<'r>> {
        let mut good = Vec::with_capacity(records.len());
        for record in records {
            let at = self.sent;
            self.sent += 1;
            let values = match kept(self.plan, record) {
                Ok(values) => values,
                Err(rejected) => {
                    self.tally.refuse(at, rejected);
                    continue;
                }
            };
            if updates(self.plan) && !self.met.insert(hashed(&key_of(self.plan, &values))) {
                let again = "the same key as another row";
                self.tally
                    .refuse(at, rejected(self.plan, record, None, REPEATED, again));
                continue;
            }
            good.push(Sent { at, record, values });
        }
        good
    }

    /// Puts records in, halving them until each that breaks a rule stands
    /// alone. An error is one that ends the whole import.
    fn put(&mut self, line: &Line, records: &[Sent<'_>]) -> Result<()> {
        let there = if updates(self.plan) {
            number(&line.rows(&there_sql(self.plan, records))?).unwrap_or(0)
        } else {
            0
        };
        match line.run(&insert_sql(self.plan, records)) {
            Ok(_) => {
                let all = u64::try_from(records.len()).unwrap_or(u64::MAX);
                let there = there.min(all);
                self.tally.report.updated += there;
                self.tally.report.inserted += all - there;
                Ok(())
            }
            Err(error) => {
                let Some((code, message)) = broken(&error) else {
                    return Err(error);
                };
                if let [one] = records {
                    let column = named(self.plan, &message);
                    let rejected = rejected(self.plan, one.record, column, code, &message);
                    self.tally.refuse(one.at, rejected);
                    return Ok(());
                }
                let (first, second) = records.split_at(records.len() / 2);
                self.put(line, first)?;
                self.put(line, second)
            }
        }
    }
}

/// Every value apart from the next, whatever is in it. Letters are taken
/// for the same in either case, as most columns do.
fn hashed(key: &[&String]) -> (u64, u64) {
    let text = format!("{key:?}").to_lowercase();
    let of = |start: u8| {
        let mut hasher = DefaultHasher::new();
        start.hash(&mut hasher);
        text.hash(&mut hasher);
        hasher.finish()
    };
    (of(0), of(1))
}

/// Counts the rows there already with the records' keys.
fn there_sql(plan: &Plan<'_>, records: &[Sent<'_>]) -> String {
    let key: Vec<String> = plan.key.iter().map(|column| name(column)).collect();
    let values: Vec<String> = records
        .iter()
        .map(|sent| {
            let values: Vec<&str> = key_of(plan, &sent.values)
                .into_iter()
                .map(String::as_str)
                .collect();
            format!("({})", values.join(", "))
        })
        .collect();
    format!(
        "SELECT COUNT(*) FROM {} WHERE ({}) IN ({})",
        whole_table(plan.schema, plan.table),
        key.join(", "),
        values.join(", ")
    )
}

fn insert_sql(plan: &Plan<'_>, records: &[Sent<'_>]) -> String {
    let names: Vec<String> = plan.columns.iter().map(|c| name(c.name)).collect();
    let rows: Vec<String> = records
        .iter()
        .map(|sent| format!("({})", sent.values.join(", ")))
        .collect();
    let again = if updates(plan) {
        // Said the way both servers know; with nothing else to set, a key
        // set to itself changes nothing.
        let others = plan
            .columns
            .iter()
            .filter(|column| !plan.key.contains(&column.name));
        let mut set: Vec<String> = others
            .map(|column| format!("{0} = VALUES({0})", name(column.name)))
            .collect();
        if set.is_empty() {
            set.extend(plan.key.first().map(|key| format!("{0} = {0}", name(key))));
        }
        format!(" ON DUPLICATE KEY UPDATE {}", set.join(", "))
    } else {
        String::new()
    };
    format!(
        "INSERT INTO {} ({}) VALUES {}{again}",
        whole_table(plan.schema, plan.table),
        names.join(", "),
        rows.join(", ")
    )
}

/// Which rule a record broke, and what is said of it; `None` for an error
/// that isn't about a record.
fn broken(error: &Error) -> Option<(&'static str, Box<str>)> {
    let said = || error.to_string().into();
    Some(match error.code()? {
        1048 | 1364 => (NOT_NULL, "the column takes no empty value".into()),
        1062 | 1586 => (REPEATED, "the same key as another row".into()),
        1216 | 1452 => (POINTS_NOWHERE, "it points at a row that isn't there".into()),
        3819 | 4025 => (CHECK, said()),
        1292 | 1411 => (BAD_DATE, said()),
        1264 | 1265 | 1366 | 1367 | 1406 | 3140 | 3141 | 1416 | 1644 => (NOT_ONE, said()),
        _ => return None,
    })
}

/// The column a server's words name: `… for column 'total' at row 1`.
fn named(plan: &Plan<'_>, message: &str) -> Option<usize> {
    let (_, rest) = message.rsplit_once("olumn ")?;
    let rest = rest.trim_start_matches(['\'', '`']);
    // MariaDB says the whole path of it.
    let rest = rest.split(" at row").next()?;
    let column = rest.trim_end_matches(['\'', '`']);
    let column = column.rsplit(['`', '.']).next()?;
    plan.columns.iter().position(|one| one.name == column)
}

fn field<'r>(column: &Column<'_>, record: &'r Record) -> Option<&'r str> {
    record.get(column.file).filter(|value| !value.is_empty())
}

/// A record's values as SQL, or why it can't go in.
fn kept(plan: &Plan<'_>, record: &Record) -> std::result::Result<Vec<String>, Rejected> {
    let each = plan.columns.iter().enumerate().map(|(at, column)| {
        // An empty field is NULL.
        let Some(text) = field(column, record) else {
            return Ok("NULL".to_owned());
        };
        value(text, column.type_name).ok_or_else(|| {
            let shown: String = text.chars().take(200).collect();
            let why = format!("\"{shown}\" can't be read as {}", column.type_name);
            rejected(plan, record, Some(at), NOT_ONE, &why)
        })
    });
    each.collect()
}

fn rejected(
    plan: &Plan<'_>,
    record: &Record,
    column: Option<usize>,
    code: &str,
    message: &str,
) -> Rejected {
    let value = column
        .and_then(|at| field(plan.columns.get(at)?, record))
        .map(|text| text.chars().take(200).collect::<String>().into());
    Rejected {
        line: record.line,
        column,
        value,
        message: message.into(),
        code: code.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_written_as_its_columns_type_or_refused() {
        assert_eq!(value(" 12 ", "int").as_deref(), Some("12"));
        assert_eq!(value("1.5", "int"), None);
        assert_eq!(value("1.5", "decimal(9,2)").as_deref(), Some("'1.5'"));
        for bad in ["twelve", "inf", "nan", "1,5"] {
            assert_eq!(value(bad, "double"), None, "{bad}");
        }
        assert_eq!(value("Yes", "BOOLEAN").as_deref(), Some("1"));
        assert_eq!(value("false", "tinyint(1)").as_deref(), Some("0"));
        assert_eq!(value("it's", "text").as_deref(), Some("'it''s'"));
        assert_eq!(
            value("2026-01-31T10:00:00.5Z", "datetime(6)").as_deref(),
            Some("CONVERT_TZ('2026-01-31 10:00:00.5', '+00:00', '+00:00')")
        );
        assert_eq!(
            value("2026-01-31 10:00:00+02", "timestamp").as_deref(),
            Some("CONVERT_TZ('2026-01-31 10:00:00', '+02:00', @@SESSION.time_zone)")
        );
        // The server says what is wrong with these.
        for bad in ["2026-02-31T10:00:00Z", "2026-01-31T25:00:00Z", "2026-01-31"] {
            assert_eq!(value(bad, "datetime"), Some(literal(bad)), "{bad}");
        }
    }

    #[test]
    fn a_column_takes_what_fits_it() {
        assert!(may_hold("varchar(20)", Kind::Decimal) && may_hold("text", Kind::Text));
        assert!(!may_hold("int unsigned", Kind::Decimal) && !may_hold("int", Kind::Text));
        assert!(may_hold("tinyint(1)", Kind::Boolean) && !may_hold("int", Kind::Boolean));
        assert!(may_hold("datetime(6)", Kind::Date) && !may_hold("datetime", Kind::Integer));
    }
}
