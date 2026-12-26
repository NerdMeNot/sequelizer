//! What goes to the server and what comes back: Hrana 3 over HTTP, as JSON
//! (<https://github.com/tursodatabase/libsql/blob/main/docs/HRANA_3_SPEC.md>).

use crate::line::is_over;
use rusqlite::types::{Value, ValueRef};
use sequelizer_engine::json::{self, quoted};
use sequelizer_sqlite::{Error, Result, Values};

/// When a step of several runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    /// The step at this place did what it should.
    Did(usize),
    /// The step at this place failed.
    Failed(usize),
    /// A transaction is open by then.
    InTransaction,
}

impl When {
    fn json(self) -> Option<String> {
        match self {
            Self::Always => None,
            Self::Did(step) => Some(format!(r#"{{"type":"ok","step":{step}}}"#)),
            Self::Failed(step) => Some(format!(r#"{{"type":"error","step":{step}}}"#)),
            Self::InTransaction => {
                Some(r#"{"type":"not","cond":{"type":"is_autocommit"}}"#.to_owned())
            }
        }
    }
}

/// One statement of a request.
#[derive(Debug)]
pub struct Step<'a> {
    pub sql: &'a str,
    pub args: Vec<Value>,
    pub when: When,
}

impl<'a> Step<'a> {
    pub const fn of(sql: &'a str, when: When) -> Self {
        Self {
            sql,
            args: Vec::new(),
            when,
        }
    }

    fn json(&self) -> String {
        let args: Vec<String> = self.args.iter().map(argument).collect();
        let args = if args.is_empty() {
            String::new()
        } else {
            format!(r#","args":[{}]"#, args.join(","))
        };
        let when = self
            .when
            .json()
            .map_or_else(String::new, |when| format!(r#","condition":{when}"#));
        format!(r#"{{"stmt":{{"sql":{}{args}}}{when}}}"#, quoted(self.sql))
    }
}

fn argument(value: &Value) -> String {
    let text = |text: &str| format!(r#"{{"type":"text","value":{}}}"#, quoted(text));
    match value {
        Value::Null => r#"{"type":"null"}"#.to_owned(),
        Value::Integer(whole) => format!(r#"{{"type":"integer","value":"{whole}"}}"#),
        Value::Real(number) if number.is_finite() => {
            format!(r#"{{"type":"float","value":{number:?}}}"#)
        }
        // JSON has no such number; a column of them reads it from its text.
        Value::Real(number) if *number < 0.0 => text("-9e999"),
        Value::Real(_) => text("9e999"),
        Value::Text(words) => text(words),
        // Nothing here sends bytes: an import has text alone.
        Value::Blob(bytes) => text(&String::from_utf8_lossy(bytes)),
    }
}

/// The steps as a batch.
pub fn batch(steps: &[Step<'_>]) -> String {
    let steps: Vec<String> = steps.iter().map(Step::json).collect();
    format!(r#"{{"steps":[{}]}}"#, steps.join(","))
}

/// A column as the server says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub name: Box<str>,
    /// The type it was made with; empty for what is worked out.
    pub type_name: Box<str>,
}

fn columns(cols: &json::Value) -> Vec<Said> {
    let text = |col: &json::Value, key| {
        let said = col.get(key).and_then(json::Value::text);
        Box::from(said.unwrap_or_default())
    };
    cols.list()
        .iter()
        .map(|col| Said {
            name: text(col, "name"),
            type_name: text(col, "decltype"),
        })
        .collect()
}

/// One row's values, as they are kept.
#[derive(Debug, Clone, PartialEq)]
pub struct Cells(pub Vec<Value>);

impl Values for Cells {
    fn value(&self, at: usize) -> Result<ValueRef<'_>> {
        self.0.get(at).map(ValueRef::from).ok_or_else(garbled)
    }
}

fn cells(row: &json::Value) -> Result<Cells> {
    row.list()
        .iter()
        .map(|value| cell(value).ok_or_else(garbled))
        .collect::<Result<_>>()
        .map(Cells)
}

fn cell(value: &json::Value) -> Option<Value> {
    let held = value.get("value");
    let text = || held.and_then(json::Value::text);
    Some(match value.get("type")?.text()? {
        "null" => Value::Null,
        "integer" => Value::Integer(text()?.parse().ok()?),
        // Too large for JSON, and sent as null: which of the two isn't said.
        "float" => Value::Real(match text() {
            Some(number) => number.parse().ok()?,
            None => f64::INFINITY,
        }),
        "text" => Value::Text(text()?.to_owned()),
        "blob" => Value::Blob(bytes(value.get("base64")?.text()?)?),
        _ => return None,
    })
}

/// Base64, with or without its padding.
fn bytes(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3 + 2);
    let (mut held, mut bits) = (0_u32, 0_u32);
    for byte in text.trim_end_matches('=').bytes() {
        let six = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        held = (held << 6 | u32::from(six)) & 0x3fff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(held >> bits & 0xff).ok()?);
        }
    }
    Some(bytes)
}

/// Something heard while steps run.
#[derive(Debug)]
pub enum Heard {
    /// The step at this place has begun.
    Began(usize, Vec<Said>),
    Row(Cells),
    /// The step under way is done: how many rows it changed.
    Ended(u64),
    /// The step at this place failed.
    Failed(usize, Error),
}

/// One line of an answer that comes as it is made. `None` for a line that
/// says nothing of the steps.
pub fn heard(line: &str) -> Result<Option<Heard>> {
    let line = json::read(line).ok_or_else(garbled)?;
    let step = || {
        let step = line.get("step").and_then(json::Value::text);
        step.and_then(|step| step.parse().ok()).ok_or_else(garbled)
    };
    Ok(match line.get("type").and_then(json::Value::text) {
        Some("row") => Some(Heard::Row(cells(line.get("row").ok_or_else(garbled)?)?)),
        Some("step_begin") => {
            let cols = line.get("cols").map_or_else(Vec::new, columns);
            Some(Heard::Began(step()?, cols))
        }
        Some("step_end") => Some(Heard::Ended(count(&line, "affected_row_count"))),
        Some("step_error") => Some(Heard::Failed(step()?, failure(line.get("error")))),
        Some("error") => return Err(failure(line.get("error"))),
        _ => None,
    })
}

fn count(of: &json::Value, key: &str) -> u64 {
    let said = of.get(key).and_then(json::Value::text);
    said.and_then(|count| count.parse().ok()).unwrap_or(0)
}

/// Where a stream goes on, and at which address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baton {
    pub baton: Box<str>,
    pub base: Option<Box<str>>,
}

/// The baton an answer starts with; `None` once the stream is over.
pub fn baton(answer: &json::Value) -> Option<Baton> {
    let text = |key| answer.get(key).and_then(json::Value::text).map(Box::from);
    Some(Baton {
        baton: text("baton")?,
        base: text("base_url"),
    })
}

/// What one statement gave.
#[derive(Debug, Default)]
pub struct Gave {
    pub columns: Vec<Said>,
    pub rows: Vec<Cells>,
    pub changed: u64,
    /// How long it took, in milliseconds, where the server says.
    pub ms: f64,
}

impl Gave {
    pub fn read(result: &json::Value) -> Result<Self> {
        Ok(Self {
            columns: result.get("cols").map_or_else(Vec::new, columns),
            rows: result
                .get("rows")
                .map_or(&[][..], json::Value::list)
                .iter()
                .map(cells)
                .collect::<Result<_>>()?,
            changed: count(result, "affected_row_count"),
            ms: result
                .get("query_duration_ms")
                .and_then(json::Value::text)
                .and_then(|ms| ms.parse().ok())
                .unwrap_or(0.0),
        })
    }
}

/// What became of each step of a batch; `None` for one that didn't run.
pub fn steps(result: &json::Value) -> Result<Vec<Option<Result<Gave>>>> {
    let of = |key| result.get(key).map_or(&[][..], json::Value::list);
    of("step_results")
        .iter()
        .zip(of("step_errors"))
        .map(|(gave, error)| {
            if error.get("message").is_some() {
                return Ok(Some(Err(failure(Some(error)))));
            }
            if gave.get("cols").is_none() {
                return Ok(None);
            }
            Gave::read(gave).map(|gave| Some(Ok(gave)))
        })
        .collect()
}

/// What a server said went wrong, in its engine's own words.
pub fn failure(error: Option<&json::Value>) -> Error {
    let message = error
        .and_then(|error| error.get("message").unwrap_or(error).text())
        .unwrap_or("the server said nothing of what went wrong");
    said(message)
}

fn said(message: &str) -> Error {
    let message = message.trim();
    let message = message
        .strip_prefix("Internal Error: `")
        .and_then(|inner| inner.strip_suffix('`'))
        .unwrap_or(message);
    let refused = ["unsupported statement: ", "SQL not allowed statement: "];
    if let Some(what) = refused.iter().find_map(|said| message.split_once(said)) {
        return Error::said(
            match what.1.trim_end_matches('`') {
                // A sentence already: "… not supported for this plan".
                said if said.contains("not supported") => said.to_owned(),
                sql => format!("this server doesn't run {sql}"),
            },
            None,
        );
    }
    // Turso's cloud, of a read-only token, in an answer that is a good one.
    if message.contains("doesn't have write permission") {
        return Error::said("this auth token may not do that: it only reads", None);
    }
    // Turso's cloud says this where libSQL's own server knows it no more.
    if message.contains("stream was idle for too long") {
        return is_over();
    }
    let message = [
        "SQLite error: ",
        "SQL input error: ",
        "SQLite input error: ",
    ]
    .iter()
    .find_map(|start| message.strip_prefix(start))
    .unwrap_or(message);
    let place = message
        .strip_suffix(')')
        .and_then(|start| start.rsplit_once(" (at offset "))
        .and_then(|(words, at)| Some((words, at.parse().ok()?)));
    match place {
        Some((words, at)) => Error::said(words, Some(at)),
        None => Error::said(message, None),
    }
}

/// Whether an auth token says of itself that it only reads.
pub fn only_reads(token: &str) -> bool {
    let says = || {
        let claims = bytes(token.split('.').nth(1)?)?;
        let claims = json::read(std::str::from_utf8(&claims).ok()?)?;
        Some(claims.get("a")?.text()? == "ro")
    };
    says().unwrap_or(false)
}

/// An answer that isn't one.
pub fn garbled() -> Error {
    Error::Unexpected("the server's answer couldn't be read: is it a libSQL server?".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_says_whether_it_only_reads() {
        assert!(only_reads("eyJhbGciOiJFZERTQSJ9.eyJhIjoicm8ifQ.x"));
        for token in [
            "eyJhbGciOiJFZERTQSJ9.eyJhIjoicncifQ.x",
            "a.*.b",
            "a..b",
            "abc",
            "",
        ] {
            assert!(!only_reads(token), "{token}");
        }
    }

    #[test]
    fn steps_are_written_as_the_server_reads_them() {
        let steps = [
            Step::of("BEGIN", When::Always),
            Step {
                sql: "INSERT INTO \"t\" VALUES (?1)",
                args: vec![
                    Value::Null,
                    Value::Integer(i64::MIN),
                    Value::Real(1e300),
                    Value::Real(f64::NEG_INFINITY),
                    Value::Text("it's \"x\"\n".into()),
                ],
                when: When::Did(0),
            },
            Step::of("ROLLBACK", When::InTransaction),
        ];
        let written = batch(&steps);
        let read = json::read(&written).unwrap();
        let steps = read.get("steps").unwrap().list();
        assert_eq!(steps[0].get("condition"), None);
        let insert = steps[1].get("stmt").unwrap();
        let args: Vec<_> = insert
            .get("args")
            .unwrap()
            .list()
            .iter()
            .map(|arg| arg.get("value").and_then(json::Value::text))
            .collect();
        assert_eq!(
            args,
            [
                None,
                Some("-9223372036854775808"),
                Some("1e300"),
                Some("-9e999"),
                Some("it's \"x\"\n")
            ]
        );
        assert_eq!(
            steps[1]
                .get("condition")
                .unwrap()
                .get("type")
                .unwrap()
                .text(),
            Some("ok")
        );
        assert!(
            written.ends_with(r#""condition":{"type":"not","cond":{"type":"is_autocommit"}}}]}"#)
        );
    }

    #[test]
    fn values_come_back_as_they_are_kept() {
        let line = r#"{"type":"row","row":[{"type":"integer","value":"-9223372036854775808"},
            {"type":"float","value":0.30000000000000004},{"type":"float","value":null},
            {"type":"null"},{"type":"text","value":"é"},{"type":"blob","base64":"AP8"},
            {"type":"blob","base64":"SGVsbG8="},{"type":"blob","base64":""}]}"#;
        let Some(Heard::Row(Cells(row))) = heard(line).unwrap() else {
            panic!("not a row");
        };
        assert_eq!(
            row,
            [
                Value::Integer(i64::MIN),
                Value::Real(0.1 + 0.2),
                Value::Real(f64::INFINITY),
                Value::Null,
                Value::Text("é".into()),
                Value::Blob(vec![0, 255]),
                Value::Blob(b"Hello".to_vec()),
                Value::Blob(Vec::new()),
            ]
        );
        for bad in [
            "",
            "<html>",
            r#"{"type":"row","row":[{"type":"integer","value":"x"}]}"#,
            r#"{"type":"row","row":[{"type":"blob","base64":"*"}]}"#,
            r#"{"type":"row","row":[{}]}"#,
            r#"{"type":"step_begin","step":-1}"#,
        ] {
            assert!(heard(bad).is_err(), "{bad}");
        }
        assert!(heard(r#"{"type":"replication_index"}"#).unwrap().is_none());
    }

    #[test]
    fn what_went_wrong_is_said_in_the_engines_words() {
        for (message, words, at) in [
            (
                "SQLite error: UNIQUE constraint failed: k.id",
                "UNIQUE constraint failed: k.id",
                None,
            ),
            (
                "SQLite input error: no such column: nope (at offset 7)",
                "no such column: nope",
                Some(7),
            ),
            (
                "Operation was blocked: SQL write operations are forbidden (current session \
                 doesn't have write permission)",
                "this auth token may not do that: it only reads",
                None,
            ),
            (
                "SQL not allowed statement: VACUUM",
                "this server doesn't run VACUUM",
                None,
            ),
            (
                "Internal Error: `SQL string could not be parsed: unsupported statement: VACUUM`",
                "this server doesn't run VACUUM",
                None,
            ),
        ] {
            let error = said(message);
            assert_eq!((&*error.to_string(), error.at()), (words, at));
        }
    }
}
