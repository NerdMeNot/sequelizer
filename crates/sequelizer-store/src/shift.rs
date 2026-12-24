//! What changed in a database's structure, kept one thing a row until a
//! person has seen it, and after that for the record.

use std::time::SystemTime;

use rusqlite::{Connection, Row, Transaction, params};
use sequelizer_context::{Name, Shift, What};

use crate::{Result, Scope, time};

/// Changes nobody has seen yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unseen {
    /// When the database was last read before the first of them; `None`
    /// when that wasn't kept.
    pub since: Option<SystemTime>,
    /// What they come to, oldest first.
    pub shifts: Vec<Shift>,
}

const fn kind(what: &What) -> &'static str {
    match what {
        What::TableAdded => "table-added",
        What::TableGone => "table-gone",
        What::ColumnAdded(_) => "column-added",
        What::ColumnGone(_) => "column-gone",
        What::Retyped(..) => "retyped",
    }
}

/// Keeps `shifts`, found `at` a read that came after the one at `since`.
pub fn keep(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    (since, at): (Option<i64>, i64),
    shifts: &[Shift],
) -> Result<()> {
    let mut insert = tx.prepare(
        "INSERT INTO structure_change
             (connection, database, at, what, since, kind, schema, tbl, col, was, now, seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0)",
    )?;
    for shift in shifts {
        let (was, now) = match &shift.what {
            What::Retyped(_, was, now) => (Some(&**was), Some(&**now)),
            _ => (None, None),
        };
        insert.execute(params![
            scope.connection,
            scope.database,
            at,
            shift.to_string(),
            since,
            kind(&shift.what),
            &*shift.table.schema,
            &*shift.table.table,
            shift.column(),
            was,
            now
        ])?;
    }
    // A database that changes all day keeps its newest 200.
    tx.execute(
        "DELETE FROM structure_change WHERE connection = ?1 AND database = ?2 AND id NOT IN (
            SELECT id FROM structure_change WHERE connection = ?1 AND database = ?2
            ORDER BY at DESC, id DESC LIMIT 200)",
        params![scope.connection, scope.database],
    )?;
    Ok(())
}

/// One row; `None` for a kind this version doesn't know.
fn read(row: &Row<'_>) -> rusqlite::Result<(Option<i64>, Option<Shift>)> {
    let text = |at: usize| -> rusqlite::Result<Box<str>> {
        Ok(row.get::<_, Option<String>>(at)?.unwrap_or_default().into())
    };
    let kind = text(1)?;
    let what = match &*kind {
        "table-added" => Some(What::TableAdded),
        "table-gone" => Some(What::TableGone),
        "column-added" => Some(What::ColumnAdded(text(4)?)),
        "column-gone" => Some(What::ColumnGone(text(4)?)),
        "retyped" => Some(What::Retyped(text(4)?, text(5)?, text(6)?)),
        _ => None,
    };
    let table = Name::new(&text(2)?, &text(3)?);
    Ok((row.get(0)?, what.map(|what| Shift { table, what })))
}

pub fn unseen(db: &Connection, scope: Scope<'_>) -> Result<Option<Unseen>> {
    let mut statement = db.prepare(
        "SELECT since, kind, schema, tbl, col, was, now FROM structure_change
         WHERE connection = ?1 AND database = ?2 AND seen = 0 ORDER BY id",
    )?;
    let rows = statement
        .query_map(params![scope.connection, scope.database], read)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let since = rows.first().and_then(|(since, _)| *since).map(time);
    let shifts = rows.into_iter().filter_map(|(_, shift)| shift).collect();
    let shifts = sequelizer_context::net(shifts);
    Ok((!shifts.is_empty()).then_some(Unseen { since, shifts }))
}
