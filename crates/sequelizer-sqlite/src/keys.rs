//! A table's keys, rules, indexes and triggers, from what `SQLite` lists
//! and what the table's own statement says.

use sequelizer_engine::rows::{KeyColumn, RowKey};
use sequelizer_engine::{
    ColumnDetail, Constraint, ConstraintKind, Fires, Index, IndexKind, Reference, Trigger,
    TriggerState,
};

use crate::catalog::{Row, number, owned, text};
use crate::parse::{self, Written};
use crate::sql::{Affinity, literal, plain_name};
use crate::{MAIN, Result, Sqlite};

/// Stands beside a row's `rowid` in its key: how often the file's
/// structure has changed. Tidying the file (`VACUUM`) counts as such a
/// change, and may give a row another `rowid`.
pub(crate) const VERSION: &str = "schema version";

/// The names `SQLite` has for a row's own number: a column may take one.
const ROW_IDS: [&str; 3] = ["rowid", "_rowid_", "oid"];

/// One foreign key as `SQLite` lists it.
pub(crate) struct Points {
    pub table: Box<str>,
    pub to: Box<str>,
    pub columns: Vec<Box<str>>,
    pub their_columns: Vec<Box<str>>,
    actions: String,
}

/// What a table's keys are.
#[derive(Debug, Default)]
pub(crate) struct Keys {
    pub constraints: Vec<Constraint>,
    pub indexes: Vec<Index>,
    pub points_to: Vec<Reference>,
    pub pointed_from: Vec<Reference>,
    pub primary: Vec<Box<str>>,
    pub written: Written,
    /// It has no `rowid`: it is kept by its key.
    pub without_rowid: bool,
}

/// An index as `SQLite` lists it, with its columns.
struct Listed {
    name: Box<str>,
    is_unique: bool,
    /// `c` made by a person, `u` a unique rule's, `pk` the key's.
    origin: Box<str>,
    sql: Box<str>,
    /// `None` for one that is worked out.
    columns: Vec<Option<Box<str>>>,
}

fn blank_index() -> Index {
    Index {
        name: "".into(),
        definition: "".into(),
        statement: "".into(),
        kind: IndexKind::Plain,
        constraint: false,
        valid: true,
        bytes: 0,
        scans: None,
        last_used: None,
    }
}

pub(crate) fn listed(columns: &[Box<str>]) -> String {
    let columns: Vec<String> = columns.iter().map(|column| plain_name(column)).collect();
    format!("({})", columns.join(", "))
}

/// Whether two lists name the same columns: `SQLite` minds no case.
fn same(one: &[Box<str>], other: &[Box<str>]) -> bool {
    one.len() == other.len()
        && one
            .iter()
            .zip(other)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

impl Sqlite {
    /// The foreign keys of `of`, or of every table.
    pub(crate) fn points(&self, of: Option<&str>) -> Result<Vec<Points>> {
        let only = of.map_or_else(String::new, |of| format!(" AND s.name = {}", literal(of)));
        let sql = format!(
            "SELECT s.name, f.id, f.\"table\", f.\"from\", coalesce(f.\"to\", \
               (SELECT k.name FROM pragma_table_xinfo(f.\"table\") k WHERE k.pk = f.seq + 1)), \
               f.on_update, f.on_delete \
             FROM sqlite_schema s, pragma_foreign_key_list(s.name) f \
             WHERE s.type = 'table'{only} ORDER BY s.name, f.id DESC, f.seq"
        );
        let mut points: Vec<Points> = Vec::new();
        let mut last = None;
        for row in &self.read(&sql)? {
            let this = (owned(row, 0), owned(row, 1));
            if last.as_ref() != Some(&this) {
                let action = |at, on: &str| match text(row, at) {
                    "NO ACTION" => String::new(),
                    action => format!(" {on} {action}"),
                };
                points.push(Points {
                    table: text(row, 0).into(),
                    to: text(row, 2).into(),
                    columns: Vec::new(),
                    their_columns: Vec::new(),
                    actions: action(5, "ON UPDATE") + &action(6, "ON DELETE"),
                });
                last = Some(this);
            }
            if let Some(points) = points.last_mut() {
                points.columns.push(text(row, 3).into());
                points.their_columns.extend(owned(row, 4));
            }
        }
        Ok(points)
    }

    fn listed_indexes(&self, table: &str) -> Result<Vec<Listed>> {
        let sql = format!(
            "SELECT i.name, i.\"unique\", i.origin, \
               (SELECT sql FROM sqlite_schema s WHERE s.type = 'index' AND s.name = i.name), \
               c.name FROM pragma_index_list({}) i, pragma_index_info(i.name) c \
             ORDER BY i.seq DESC, c.seqno",
            literal(table)
        );
        let mut indexes: Vec<Listed> = Vec::new();
        for row in &self.read(&sql)? {
            if indexes
                .last()
                .is_none_or(|index| *index.name != *text(row, 0))
            {
                indexes.push(Listed {
                    name: text(row, 0).into(),
                    is_unique: text(row, 1) == "1",
                    origin: text(row, 2).into(),
                    sql: text(row, 3).into(),
                    columns: Vec::new(),
                });
            }
            if let Some(index) = indexes.last_mut() {
                index.columns.push(owned(row, 4));
            }
        }
        Ok(indexes)
    }

    /// Whether `table` has an index, or a key, that starts with `column`.
    fn is_indexed(&self, table: &str, column: &str) -> Result<bool> {
        let sql = format!(
            "SELECT 1 FROM pragma_table_xinfo({table}) WHERE pk = 1 AND name = {column} COLLATE NOCASE \
             UNION ALL SELECT 1 FROM pragma_index_list({table}) i, pragma_index_info(i.name) c \
               WHERE c.seqno = 0 AND c.name = {column} COLLATE NOCASE LIMIT 1",
            table = literal(table),
            column = literal(column)
        );
        Ok(!self.read(&sql)?.is_empty())
    }

    /// A foreign key as seen from one end.
    fn end(&self, points: &Points, from_here: bool) -> Result<Reference> {
        let (other, columns, other_columns) = if from_here {
            (&points.to, &points.columns, &points.their_columns)
        } else {
            (&points.table, &points.their_columns, &points.columns)
        };
        // Both ends are shown apart from each other: each has its own copy.
        Ok(Reference {
            constraint: listed(&points.columns).into(),
            table: other.clone(),
            other_schema: MAIN.into(),
            other_name: other.clone(),
            columns: columns.clone(),
            other_columns: other_columns.clone(),
            indexed: match points.columns.first() {
                Some(first) => self.is_indexed(&points.table, first)?,
                None => false,
            },
        })
    }

    /// The columns of the primary key, in its order.
    pub(crate) fn primary(&self, table: &str) -> Result<Vec<Box<str>>> {
        let sql = format!(
            "SELECT name FROM pragma_table_xinfo({}) WHERE pk > 0 ORDER BY pk",
            literal(table)
        );
        Ok(self
            .read(&sql)?
            .iter()
            .map(|row: &Row| text(row, 0).into())
            .collect())
    }

    /// A table's constraints, indexes, key, and the foreign keys at both
    /// ends. `sql` is the statement that made it.
    pub(crate) fn keys(&self, table: &str, sql: &str) -> Result<Keys> {
        let written = parse::table(sql);
        let name = |kind, columns: &[Box<str>]| {
            written
                .constraints
                .iter()
                .find(|said| said.kind == kind && same(&said.columns, columns))
                // The constraint is told apart from how it was written.
                .and_then(|said| said.name.clone())
        };
        let primary = self.primary(table)?;
        let made = self.listed_indexes(table)?;
        let mut keys = Keys::default();
        if !primary.is_empty() {
            keys.constraints.push(Constraint {
                name: name(ConstraintKind::PrimaryKey, &primary).unwrap_or_default(),
                kind: ConstraintKind::PrimaryKey,
                definition: format!("PRIMARY KEY {}", listed(&primary)).into(),
            });
            if !made.iter().any(|index| &*index.origin == "pk") {
                // The table itself is kept in the order of it.
                keys.indexes.push(Index {
                    name: "rowid".into(),
                    definition: listed(&primary).into(),
                    kind: IndexKind::Primary,
                    constraint: true,
                    ..blank_index()
                });
            }
        }
        for index in made {
            let columns: Vec<Box<str>> = index
                .columns
                .into_iter()
                .map(|column| column.unwrap_or_else(|| "(expression)".into()))
                .collect();
            if &*index.origin == "u" {
                keys.constraints.push(Constraint {
                    name: name(ConstraintKind::Unique, &columns).unwrap_or_default(),
                    kind: ConstraintKind::Unique,
                    definition: format!("UNIQUE {}", listed(&columns)).into(),
                });
            }
            keys.indexes.push(Index {
                definition: listed(&columns).into(),
                kind: match (&*index.origin, index.is_unique) {
                    ("pk", _) => IndexKind::Primary,
                    (_, true) => IndexKind::Unique,
                    _ => IndexKind::Plain,
                },
                constraint: &*index.origin != "c",
                name: index.name,
                statement: index.sql,
                ..blank_index()
            });
        }
        for points in self.points(None)? {
            let (is_mine, is_theirs) = (
                points.table.eq_ignore_ascii_case(table),
                points.to.eq_ignore_ascii_case(table),
            );
            if is_mine {
                keys.points_to.push(self.end(&points, true)?);
                keys.constraints.push(Constraint {
                    name: name(ConstraintKind::ForeignKey, &points.columns).unwrap_or_default(),
                    kind: ConstraintKind::ForeignKey,
                    definition: format!(
                        "FOREIGN KEY {} REFERENCES {} {}{}",
                        listed(&points.columns),
                        plain_name(&points.to),
                        listed(&points.their_columns),
                        points.actions
                    )
                    .into(),
                });
            }
            if is_theirs {
                keys.pointed_from.push(self.end(&points, false)?);
            }
        }
        let checks = written
            .constraints
            .iter()
            .filter(|said| said.kind == ConstraintKind::Check);
        // Shown apart from what the statement says.
        keys.constraints.extend(checks.map(|said| Constraint {
            name: said.name.clone().unwrap_or_default(),
            kind: ConstraintKind::Check,
            definition: said.text.clone(),
        }));
        let sql = format!(
            "SELECT wr FROM pragma_table_list WHERE schema = 'main' AND name = {}",
            literal(table)
        );
        keys.without_rowid = self
            .read(&sql)?
            .first()
            .is_some_and(|row| text(row, 0) == "1");
        keys.primary = primary;
        keys.written = written;
        Ok(keys)
    }

    /// What runs by itself when the table changes.
    pub(crate) fn triggers(&self, table: &str) -> Result<Vec<Trigger>> {
        let sql = format!(
            "SELECT name, sql FROM sqlite_schema WHERE type = 'trigger' \
             AND tbl_name = {} COLLATE NOCASE ORDER BY name",
            literal(table)
        );
        Ok(self
            .read(&sql)?
            .iter()
            .map(|row| {
                let fired = parse::trigger(text(row, 1));
                Trigger {
                    name: text(row, 0).into(),
                    when: format!("{} {}, each row", fired.when, fired.event).into(),
                    fires: Fires {
                        insert: fired.event == "INSERT",
                        update: (fired.event == "UPDATE").then(|| fired.of.into()),
                        delete: fired.event == "DELETE",
                    },
                    calls: "its own statements".into(),
                    state: TriggerState::Enabled,
                    statement: text(row, 1).into(),
                }
            })
            .collect())
    }
}

/// How a table's rows are told apart: by its key, else by the row's own
/// number. `None` for one whose columns hide every name of that.
pub(crate) fn row_key(keys: &Keys, columns: &[ColumnDetail]) -> Option<RowKey> {
    let found = |name: &str| {
        columns
            .iter()
            .find(|one| one.name.eq_ignore_ascii_case(name))
    };
    // Where a column has no type, 5 and '5' are two keys that look alike.
    let is_plain = |column: &ColumnDetail| {
        Affinity::of(&column.type_name) != Affinity::AsGiven
            || column.type_name.to_ascii_uppercase().contains("BLOB")
    };
    let by_key: Option<Vec<KeyColumn>> = keys
        .primary
        .iter()
        .map(|name| {
            let column = found(name)?;
            (is_plain(column) || keys.without_rowid).then(|| KeyColumn {
                // The key travels with every page of the table.
                name: column.name.clone(),
                type_name: column.type_name.clone(),
            })
        })
        .collect();
    if let Some(columns) = by_key.filter(|columns| !columns.is_empty()) {
        return Some(RowKey { columns });
    }
    let id = ROW_IDS
        .into_iter()
        .find(|id| found(id).is_none())
        .filter(|_| !keys.without_rowid)?;
    Some(RowKey {
        columns: [id, VERSION]
            .into_iter()
            .map(|name| KeyColumn {
                name: name.into(),
                type_name: "INTEGER".into(),
            })
            .collect(),
    })
}

/// Whether the key's first column is a row's own number, for a table that
/// has no better.
pub(crate) fn is_row_id(key: &RowKey) -> bool {
    matches!(key.columns.as_slice(), [_, version] if *version.name == *VERSION)
}

/// The number itself, where the table's only key is one of whole numbers.
pub(crate) fn fills_itself(keys: &Keys, column: &str, type_name: &str) -> bool {
    !keys.without_rowid
        && type_name.eq_ignore_ascii_case("INTEGER")
        && matches!(keys.primary.as_slice(), [only] if only.eq_ignore_ascii_case(column))
}

/// The first column of `row` as a number, for a count.
pub(crate) fn count(rows: &[Row]) -> u64 {
    rows.first().and_then(|row| number(row, 0)).unwrap_or(0)
}
