//! A table's pending [`Edits`] as statements, and running them.
//!
//! The statements are written to be read: the commit dialog shows exactly
//! what runs. Each touches one row, found by its key; an update also
//! checks that the columns it changes still hold what the person saw
//! ("only if nobody changed it"). They run in one transaction, and each
//! must touch its one row: if one touches none, or the server refuses
//! one, everything is rolled back and the reason is told.
//!
//! Values go as untyped literals (`'pending'`, or bare for an exact
//! number), which the server reads as the column's own type, so enums,
//! domains and arrays need no casts.

use sequelizer_engine::edit::{Edits, Pending, Refusal};
use tokio_postgres::SimpleQueryMessage;

use crate::ddl::name;
use crate::keyset::RowKey;
use crate::{Error, Result, Server};

/// The table the edits are for, and its columns' types.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub key: &'a RowKey,
    /// Each column's name and type, as `format_type` writes it.
    pub types: &'a [(&'a str, &'a str)],
}

/// One statement of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    /// Said after it in the script, as a comment.
    pub note: Option<&'static str>,
    /// For an existing row, its table and the conditions that find it as
    /// the person saw it, to look for when the statement touches none.
    seen: Option<(String, String)>,
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// Committed: every statement touched its row.
    Done { rows: u64 },
    /// Rolled back, and why.
    Refused(Refusal),
}

/// Exact numbers, written bare.
const EXACT: [&str; 5] = ["smallint", "integer", "bigint", "numeric", "decimal"];

/// Types with no `=`: an update checks them by their text.
const NO_EQUALITY: [&str; 8] = [
    "xml", "point", "line", "lseg", "box", "path", "polygon", "circle",
];

/// A string literal: `'…'`, or `E'…'` when it holds a backslash, so it
/// reads the same whatever `standard_conforming_strings` is.
pub(crate) fn quoted(text: &str) -> String {
    if text.contains('\\') {
        format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
    } else {
        format!("'{}'", text.replace('\'', "''"))
    }
}

/// Whether `text` is a plain decimal number: `-12`, `3.50`, `1e6`.
fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = digits
        .split_once(['e', 'E'])
        .map_or((digits, None), |(m, e)| (m, Some(e)));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['-', '+']).unwrap_or(e);
        !e.is_empty() && all_digits(e)
    });
    !whole.is_empty() && all_digits(whole) && all_digits(fraction) && exponent_ok
}

/// The type's name without its modifier or array brackets: `numeric`
/// for `numeric(10,2)[]`.
fn base(type_name: &str) -> &str {
    type_name
        .split(['(', '['])
        .next()
        .unwrap_or(type_name)
        .trim()
}

/// A value as the statement writes it.
fn value(text: Option<&str>, type_name: &str) -> String {
    match text {
        None => "NULL".to_owned(),
        Some(text)
            if !type_name.ends_with(']') && EXACT.contains(&base(type_name)) && is_number(text) =>
        {
            text.to_owned()
        }
        Some(text) => quoted(text),
    }
}

/// `column` still holds `text`.
fn holds(column: &str, text: Option<&str>, type_name: &str) -> String {
    let column = name(column);
    let Some(text) = text else {
        return format!("{column} IS NULL");
    };
    let kind = base(type_name);
    if kind == "json" && !type_name.ends_with(']') {
        format!("{column}::jsonb = {}::jsonb", quoted(text))
    } else if NO_EQUALITY.contains(&kind) {
        format!("{column}::text = {}", quoted(text))
    } else {
        format!("{column} = {}", value(Some(text), type_name))
    }
}

impl Target<'_> {
    fn type_of(&self, column: &str) -> Result<&str> {
        self.types
            .iter()
            .find(|(name, _)| *name == column)
            .map(|(_, type_name)| *type_name)
            .ok_or_else(|| Error::Unexpected(format!("an edit to unknown column {column}").into()))
    }

    fn relation(&self) -> String {
        format!("{}.{}", name(self.schema), name(self.table))
    }

    /// `id = 7`, and `AND` for each further key column.
    fn by_key(&self, key: &[Box<str>]) -> Result<Vec<String>> {
        if key.len() != self.key.columns.len() {
            return Err(Error::Unexpected(
                "a row's key has the wrong number of values".into(),
            ));
        }
        Ok(self
            .key
            .columns
            .iter()
            .zip(key)
            .map(|(column, text)| holds(&column.name, Some(text), &column.type_name))
            .collect())
    }

    fn statement(&self, pending: &Pending) -> Result<Statement> {
        match pending {
            Pending::Update { key, changes } => {
                let set = changes
                    .iter()
                    .map(|change| {
                        let type_name = self.type_of(&change.column)?;
                        Ok(format!(
                            "{} = {}",
                            name(&change.column),
                            value(change.after.as_deref(), type_name)
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let guards = changes
                    .iter()
                    .map(|change| {
                        let type_name = self.type_of(&change.column)?;
                        Ok(holds(&change.column, change.before.as_deref(), type_name))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let conditions = self.by_key(key)?;
                let condition = format!(
                    "{}\n  AND {}",
                    conditions.join("\n  AND "),
                    guards.join("\n  AND ")
                );
                Ok(Statement {
                    sql: format!(
                        "UPDATE {}\nSET {}\nWHERE {condition}",
                        self.relation(),
                        set.join(", "),
                    ),
                    note: Some("only if nobody changed it"),
                    seen: Some((self.relation(), condition)),
                })
            }
            Pending::Delete { key } => {
                let condition = self.by_key(key)?.join("\n  AND ");
                Ok(Statement {
                    sql: format!("DELETE FROM {}\nWHERE {condition}", self.relation()),
                    note: None,
                    seen: Some((self.relation(), condition)),
                })
            }
            Pending::Insert { values } if values.is_empty() => Ok(Statement {
                sql: format!("INSERT INTO {} DEFAULT VALUES", self.relation()),
                note: None,
                seen: None,
            }),
            Pending::Insert { values } => {
                let columns: Vec<String> = values.iter().map(|(c, _)| name(c)).collect();
                let written = values
                    .iter()
                    .map(|(column, text)| Ok(value(text.as_deref(), self.type_of(column)?)))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Statement {
                    sql: format!(
                        "INSERT INTO {} ({})\nVALUES ({})",
                        self.relation(),
                        columns.join(", "),
                        written.join(", ")
                    ),
                    note: None,
                    seen: None,
                })
            }
        }
    }
}

/// The statements for `edits`, in the order they were made.
///
/// # Errors
/// When an edit names a column the table doesn't have, or a key of the
/// wrong length.
pub fn statements(target: &Target<'_>, edits: &Edits) -> Result<Vec<Statement>> {
    edits
        .iter()
        .map(|pending| target.statement(pending))
        .collect()
}

/// Rows as one statement that adds them to `schema.table`: values as
/// the server wrote them, bare where the column is numeric and the value
/// an exact number. For "Copy as SQL INSERT".
#[must_use]
pub fn insert_rows(
    schema: &str,
    table: &str,
    columns: &[(&str, bool)],
    rows: &[Vec<Option<&str>>],
) -> String {
    let names: Vec<String> = columns.iter().map(|(c, _)| name(c)).collect();
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let values: Vec<String> = row
                .iter()
                .zip(columns)
                .map(|(value, (_, numeric))| match value {
                    Some(text) if *numeric && is_number(text) => (*text).to_owned(),
                    Some(text) => quoted(text),
                    None => "NULL".to_owned(),
                })
                .collect();
            format!("  ({})", values.join(", "))
        })
        .collect();
    format!(
        "INSERT INTO {}.{} ({}) VALUES\n{};\n",
        name(schema),
        name(table),
        names.join(", "),
        rows.join(",\n")
    )
}

/// The whole commit as the person reads it.
#[must_use]
pub fn script(statements: &[Statement]) -> String {
    let mut text = String::from("BEGIN;\n");
    for statement in statements {
        text.push_str(&statement.sql);
        text.push(';');
        if let Some(note) = statement.note {
            text.push_str(" -- ");
            text.push_str(note);
        }
        text.push('\n');
    }
    text.push_str("COMMIT;");
    text
}

/// The rows a statement's reply says it touched.
fn touched(messages: &[SimpleQueryMessage]) -> u64 {
    messages
        .iter()
        .find_map(|m| match m {
            SimpleQueryMessage::CommandComplete(rows) => Some(*rows),
            _ => None,
        })
        .unwrap_or(0)
}

/// What the server's error means for a commit, if it is the server's.
fn refusal(error: &Error, statement: usize) -> Option<Refusal> {
    let Error::Postgres(inner) = error else {
        return None;
    };
    let db = inner.as_db_error()?;
    let message: Box<str> = db.message().into();
    Some(if db.code().code() == "42501" {
        if message.contains("row-level security") {
            Refusal::RowPolicy { statement, message }
        } else {
            Refusal::Privilege { statement, message }
        }
    } else {
        Refusal::Server {
            statement,
            message,
            detail: db.detail().map(Into::into),
        }
    })
}

impl Server {
    /// Runs `statements` in one transaction, each of which must touch one
    /// row; commits only if all do. An open result of ours is closed
    /// first (its transaction ends): the connection holds one at a time.
    /// Inside a transaction the person began, nothing runs.
    pub async fn apply_edits(&mut self, statements: &[Statement]) -> Result<Applied> {
        if self.in_transaction {
            return Ok(Applied::Refused(Refusal::InTransaction));
        }
        self.close_rows().await?;
        self.client.batch_execute("BEGIN").await?;
        let outcome = self.apply_each(statements).await;
        match outcome {
            Ok(None) => {
                self.client.batch_execute("COMMIT").await?;
                Ok(Applied::Done {
                    rows: u64::try_from(statements.len()).unwrap_or(u64::MAX),
                })
            }
            Ok(Some(refused)) => {
                self.client.batch_execute("ROLLBACK").await?;
                Ok(Applied::Refused(refused))
            }
            Err(error) => {
                // The transaction is aborted or the connection gone; the
                // statement's own error is what to report.
                self.client.batch_execute("ROLLBACK").await.ok();
                Err(error)
            }
        }
    }

    /// Each statement in turn, inside the transaction: the first refusal,
    /// if any.
    async fn apply_each(&self, statements: &[Statement]) -> Result<Option<Refusal>> {
        for (at, statement) in statements.iter().enumerate() {
            let messages = match self.client.simple_query(&statement.sql).await {
                Ok(messages) => messages,
                Err(error) => {
                    let error = Error::from(error);
                    return match refusal(&error, at) {
                        Some(refused) => Ok(Some(refused)),
                        None => Err(error),
                    };
                }
            };
            if touched(&messages) != 1 {
                return Ok(Some(self.untouched(statement, at).await?));
            }
        }
        Ok(None)
    }

    /// Why a statement touched no row: the row is there as the person saw
    /// it but a row-level security policy hides it from the change, or a
    /// trigger skipped it; or it is not there as they saw it any more.
    async fn untouched(&self, statement: &Statement, at: usize) -> Result<Refusal> {
        let Some((relation, condition)) = &statement.seen else {
            // A new row that a trigger skipped.
            return Ok(Refusal::Server {
                statement: at,
                message: "no row was added: a trigger on the table skipped it".into(),
                detail: None,
            });
        };
        let sql = format!(
            "SELECT c.relrowsecurity FROM pg_catalog.pg_class c \
             WHERE c.oid = {}::regclass AND EXISTS (SELECT 1 FROM {relation} WHERE {condition})",
            quoted(relation)
        );
        let messages = self.client.simple_query(&sql).await?;
        let row_security = messages.iter().find_map(|m| match m {
            SimpleQueryMessage::Row(row) => row.get(0).map(|v| v == "t"),
            _ => None,
        });
        Ok(match row_security {
            None => Refusal::Stale { statement: at },
            Some(true) => Refusal::RowPolicy {
                statement: at,
                message:
                    "a row-level security policy lets this login read the row but not change it"
                        .into(),
            },
            Some(false) => Refusal::Server {
                statement: at,
                message: "a trigger on the table skipped the row".into(),
                detail: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::edit::Edits;

    use super::{Statement, Target, holds, is_number, script, statements, value};
    use crate::keyset::{KeyColumn, RowKey};

    fn key() -> RowKey {
        RowKey {
            columns: vec![KeyColumn {
                name: "id".into(),
                type_name: "bigint".into(),
            }],
        }
    }

    const TYPES: [(&str, &str); 5] = [
        ("id", "bigint"),
        ("status", "text"),
        ("total", "numeric(10,2)"),
        ("meta", "json"),
        ("Note", "character varying(20)"),
    ];

    #[test]
    fn a_changed_cell_is_an_update_that_checks_what_was_seen() {
        let key = key();
        let target = Target {
            schema: "public",
            table: "orders",
            key: &key,
            types: &TYPES,
        };
        let mut edits = Edits::default();
        edits.set(&["48117703"], "status", Some("pending"), Some("cancelled"));
        let written = statements(&target, &edits).unwrap();
        assert_eq!(
            script(&written),
            "BEGIN;\n\
             UPDATE public.orders\n\
             SET status = 'cancelled'\n\
             WHERE id = 48117703\n  \
             AND status = 'pending'; -- only if nobody changed it\n\
             COMMIT;"
        );

        let mut edits = Edits::default();
        edits.set(&["1"], "total", Some("2.50"), None);
        edits.set(&["1"], "Note", None, Some("it's \\ here"));
        edits.toggle_delete(&["2"]);
        edits.insert(vec![("status".into(), Some("new".into()))]);
        edits.insert(Vec::new());
        let written: Vec<String> = statements(&target, &edits)
            .unwrap()
            .into_iter()
            .map(|s: Statement| s.sql)
            .collect();
        assert_eq!(
            written,
            [
                "UPDATE public.orders\n\
                 SET total = NULL, \"Note\" = E'it''s \\\\ here'\n\
                 WHERE id = 1\n  \
                 AND total = 2.50\n  \
                 AND \"Note\" IS NULL",
                "DELETE FROM public.orders\nWHERE id = 2",
                "INSERT INTO public.orders (status)\nVALUES ('new')",
                "INSERT INTO public.orders DEFAULT VALUES",
            ]
        );

        let mut edits = Edits::default();
        edits.set(&["1"], "nope", None, Some("x"));
        assert!(statements(&target, &edits).is_err());
        let mut edits = Edits::default();
        edits.toggle_delete(&["1", "2"]);
        assert!(statements(&target, &edits).is_err());
    }

    #[test]
    fn rows_copy_as_one_insert() {
        assert_eq!(
            super::insert_rows(
                "shop",
                "Orders",
                &[("id", true), ("note", false)],
                &[vec![Some("1"), Some("it's")], vec![Some("x"), None]],
            ),
            "INSERT INTO shop.\"Orders\" (id, note) VALUES\n  (1, 'it''s'),\n  ('x', NULL);\n"
        );
    }

    #[test]
    fn values_are_bare_only_when_exact_numbers() {
        assert_eq!(value(Some("12"), "integer"), "12");
        assert_eq!(value(Some("-1.5e3"), "numeric(10,2)"), "-1.5e3");
        assert_eq!(value(Some("NaN"), "numeric"), "'NaN'");
        // Floats are compared as the column's own type, never as numeric.
        assert_eq!(value(Some("212.4"), "real"), "'212.4'");
        assert_eq!(value(Some("{1,2}"), "integer[]"), "'{1,2}'");
        assert_eq!(
            value(Some("1; DROP TABLE x"), "integer"),
            "'1; DROP TABLE x'"
        );
        assert_eq!(value(None, "integer"), "NULL");
        assert!(!is_number("") && !is_number("-") && !is_number("1e") && !is_number(".5"));
        assert!(is_number("0.50") && is_number("1E+9"));
    }

    #[test]
    fn a_type_without_equality_is_checked_by_its_text() {
        assert_eq!(
            holds("meta", Some("{}"), "json"),
            "meta::jsonb = '{}'::jsonb"
        );
        assert_eq!(holds("meta", Some("{}"), "jsonb"), "meta = '{}'");
        assert_eq!(holds("at", Some("(1,2)"), "point"), "at::text = '(1,2)'");
        assert_eq!(holds("at", None, "point"), "at IS NULL");
    }
}
