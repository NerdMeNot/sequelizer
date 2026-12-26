//! A plain `DuckDB` file: a database whose rows are in the file itself,
//! with keys, indexes, sequences and types, and no history.
//!
//! What a lake and a file share is in the other modules; this is the rest.
//! One thing differs that matters: a row's `rowid` is not its own for
//! long. Once rows are deleted and the file tidied, later rows move up,
//! in tables with a key too. So a row is found by the table's key, or
//! where it has none by its `rowid` and a hash of all it holds: one that
//! has moved, or changed, is then not found, never mistaken for another.

use std::collections::BTreeMap;
use std::path::Path;

use sequelizer_context::{Name, Reference as Points};
use sequelizer_engine::rows::{KeyColumn, RowKey};
use sequelizer_engine::{
    Constraint, ConstraintKind, Index, IndexDetails, IndexKind, ObjectDetails, ObjectKind,
    Reference, SequenceInfo, TypeDetails, TypeShape,
};

use crate::address::is_far;
use crate::catalog::{Row, TableName, number, owned, text};
use crate::rows::read_text;
use crate::shared::{self, What};
use crate::sql::{literal, name, plain_name};
use crate::table::{ROW_HASH, ROW_ID};
use crate::{Error, Holds, Lake, Result, Storage, address, settings, sign_in, version_of};

/// The file attached as `alias` to a new `DuckDB`, `with` what the store
/// it is in needs.
fn attached(path: &str, alias: &str, with: Storage<'_>) -> Result<duckdb::Connection> {
    let connection = duckdb::Connection::open_in_memory_with_flags(settings()?)?;
    if let Storage::Keys(keys) = with {
        sign_in(&connection, &keys.sign_in())?;
    }
    let only_read = if is_far(path) { ", READ_ONLY" } else { "" };
    connection.execute_batch(&format!(
        "ATTACH {} AS {} (TYPE duckdb{only_read})",
        literal(path),
        name(alias)
    ))?;
    Ok(connection)
}

impl Lake {
    /// Opens the `DuckDB` file at `path`; with `make`, a new one where
    /// there is none.
    pub fn open_file(path: &str, make: bool) -> Result<Self> {
        Self::open_file_with(path, make, Storage::Plain)
    }

    /// Opens the `DuckDB` file at `path`, on this computer or in a store,
    /// signed in to `storage`: for the file itself, and for the files its
    /// queries read there.
    pub fn open_file_with(path: &str, make: bool, storage: Storage<'_>) -> Result<Self> {
        let far = is_far(path);
        if !far && !make && !Path::new(path).is_file() {
            return Err(Error::NoFile(path.into()));
        }
        let alias = address::alias(sequelizer_engine::lake::name_of(path));
        let open = || attached(path, &alias, storage);
        // One in a store is never written, so nothing has to be shared.
        let shared = if far {
            None
        } else {
            Some(shared::instance(path, What::File, open)?)
        };
        let person = match &shared {
            Some(shared) => shared.connection()?,
            None => open().map_err(|error| Error::Files(Box::new(error)))?,
        };
        let using = format!("USE {}", name(&alias));
        person.execute_batch(&using)?;
        let side = person.try_clone()?;
        side.execute_batch(&using)?;
        if let (Some(_), Storage::Keys(keys)) = (&shared, storage) {
            // Another window may have opened it, without them.
            sign_in(&side, &keys.sign_in())?;
        }
        let version: String = side.query_row("SELECT version()", [], |row| row.get(0))?;
        let version = version_of(version.trim_start_matches('v'));
        let holds = Holds::File(path.into());
        Ok(Self {
            is_only_read: far,
            ..Self::made((person, side), &alias, holds, version, shared)
        })
    }

    /// How large the file is, wherever it is.
    pub(crate) fn whole_bytes(&self, path: &str) -> Result<u64> {
        if !is_far(path) {
            return Ok(Self::file_bytes(path));
        }
        let sql = format!(
            "SELECT block_size * total_blocks FROM pragma_database_size() \
             WHERE database_name = {}",
            literal(self.alias())
        );
        let sized = self.read(&sql, 1)?;
        Ok(sized.first().and_then(|row| number(row, 0)).unwrap_or(0))
    }

    /// The file's size, with what isn't put in its place yet.
    pub(crate) fn file_bytes(path: &str) -> u64 {
        [path.to_owned(), format!("{path}.wal")]
            .iter()
            .filter_map(|file| std::fs::metadata(file).ok())
            .map(|file| file.len())
            .sum()
    }

    /// Something that differs once a file's structure does.
    pub(crate) fn file_fingerprint(&self) -> Result<Box<str>> {
        let file = literal(self.alias());
        // Each made of all that is shown of it, added up in any order.
        let sql = format!(
            "SELECT string_agg(part, '-') FROM ( \
               SELECT count(*) || '.' || coalesce(bit_xor(hash(schema_name, table_name, \
                 column_name, data_type, column_default, is_nullable, comment)), 0) AS part \
                 FROM duckdb_columns() WHERE database_name = {file} AND NOT internal \
               UNION ALL SELECT count(*) || '.' || coalesce(bit_xor(hash(schema_name, \
                 table_name, comment)), 0) \
                 FROM duckdb_tables() WHERE database_name = {file} AND NOT internal \
               UNION ALL SELECT count(*) || '.' || coalesce(bit_xor(hash(schema_name, \
                 view_name, sql, comment)), 0) \
                 FROM duckdb_views() WHERE database_name = {file} AND NOT internal \
               UNION ALL SELECT count(*) || '.' || coalesce(bit_xor(hash(schema_name, \
                 index_name, sql)), 0) FROM duckdb_indexes() WHERE database_name = {file} \
               UNION ALL SELECT count(*) || '.' || coalesce(bit_xor(hash(schema_name, \
                 function_name, macro_definition)), 0) \
                 FROM duckdb_functions() WHERE database_name = {file} AND NOT internal)"
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    /// The bytes a table's rows take in the file: whole blocks, some
    /// shared with others.
    pub(crate) fn table_bytes(&self, schema: &str, table: &str) -> Result<u64> {
        let relation = format!("{}.{}.{}", name(self.alias()), name(schema), name(table));
        let sql = format!(
            "SELECT count(DISTINCT block_id) * (SELECT block_size FROM pragma_database_size() \
               WHERE database_name = {}) FROM pragma_storage_info({}) WHERE persistent",
            literal(self.alias()),
            literal(&relation)
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .and_then(|row| number(row, 0))
            .unwrap_or(0))
    }

    fn constraints_where(&self, tests: &str) -> Result<Vec<Told>> {
        let sql = format!(
            "SELECT schema_name, table_name, constraint_type, constraint_name, constraint_text, \
               to_json(constraint_column_names), referenced_table, \
               to_json(referenced_column_names) \
             FROM duckdb_constraints() WHERE database_name = {} \
               AND constraint_type <> 'NOT NULL'{tests} \
             ORDER BY schema_name, table_name, constraint_index",
            literal(self.alias())
        );
        Ok(self.read(&sql, 8)?.iter().filter_map(Told::of).collect())
    }

    /// Each table's foreign keys, for the catalog.
    pub(crate) fn all_references(&self) -> Result<BTreeMap<TableName, Vec<Points>>> {
        if self.is_lake() {
            return Ok(BTreeMap::new());
        }
        let mut all: BTreeMap<TableName, Vec<Points>> = BTreeMap::new();
        for told in self.constraints_where(" AND constraint_type = 'FOREIGN KEY'")? {
            // A key points inside its own schema.
            let target = Name::new(&told.schema, &told.points_to);
            all.entry((told.schema, told.table))
                .or_default()
                .push(Points {
                    columns: told.columns.into(),
                    target,
                    target_columns: told.their_columns.into(),
                });
        }
        Ok(all)
    }

    /// A table's constraints, indexes, key, and the foreign keys at both
    /// ends.
    pub(crate) fn keys(&self, schema: &str, table: &str) -> Result<Keys> {
        if self.is_lake() {
            return Ok(Keys::default());
        }
        let told = self.constraints_where(&format!(
            " AND schema_name = {} AND (table_name = {table} OR referenced_table = {table})",
            literal(schema),
            table = literal(table)
        ))?;
        let indexes = self.indexes(schema)?;
        let mine = |one: &&Told| *one.table == *table;
        let points_to = told
            .iter()
            .filter(mine)
            .filter(|one| one.kind == ConstraintKind::ForeignKey)
            .map(|one| one.end(&one.points_to, &one.columns, &one.their_columns, &indexes))
            .collect();
        let pointed_from = told
            .iter()
            .filter(|one| *one.points_to == *table)
            .map(|one| one.end(&one.table, &one.their_columns, &one.columns, &indexes))
            .collect();
        let backing = told.iter().filter(mine).filter_map(|one| {
            let kind = match one.kind {
                ConstraintKind::PrimaryKey => IndexKind::Primary,
                ConstraintKind::Unique => IndexKind::Unique,
                _ => return None,
            };
            Some(Index {
                name: one.name.clone(),
                definition: listed(&one.columns).into(),
                statement: "".into(),
                kind,
                constraint: true,
                ..blank_index()
            })
        });
        let made = indexes
            .iter()
            .filter(|(of, ..)| **of == *table)
            .map(|(_, index, _)| index.clone());
        Ok(Keys {
            indexes: backing.chain(made).collect(),
            constraints: told
                .iter()
                .filter(mine)
                .map(|one| Constraint {
                    name: one.name.clone(),
                    kind: one.kind,
                    definition: one.definition(),
                })
                .collect(),
            points_to,
            pointed_from,
            primary: told
                .into_iter()
                .find(|one| *one.table == *table && one.kind == ConstraintKind::PrimaryKey)
                .map(|one| one.columns),
        })
    }

    /// The columns that must differ from row to row, besides the key.
    pub(crate) fn unique(&self, schema: &str, table: &str) -> Result<Vec<Vec<Box<str>>>> {
        if self.is_lake() {
            return Ok(Vec::new());
        }
        let told = self.constraints_where(&format!(
            " AND constraint_type = 'UNIQUE' AND schema_name = {} AND table_name = {}",
            literal(schema),
            literal(table)
        ))?;
        Ok(told.into_iter().map(|one| one.columns).collect())
    }

    /// The indexes people made in `schema`: each with its table and its
    /// first column.
    fn indexes(&self, schema: &str) -> Result<Vec<Made>> {
        let sql = format!(
            "SELECT table_name, index_name, is_unique, expressions, sql FROM duckdb_indexes() \
             WHERE database_name = {} AND schema_name = {} ORDER BY index_name",
            literal(self.alias()),
            literal(schema)
        );
        Ok(self
            .read(&sql, 5)?
            .iter()
            .map(|row| {
                let on = text(row, 3).trim_matches(['[', ']']);
                let first = on.split(',').next().unwrap_or_default();
                let index = Index {
                    name: text(row, 1).into(),
                    definition: format!("({on})").into(),
                    statement: text(row, 4).trim_end_matches(';').into(),
                    kind: if text(row, 2) == "true" {
                        IndexKind::Unique
                    } else {
                        IndexKind::Plain
                    },
                    ..blank_index()
                };
                (
                    text(row, 0).into(),
                    index,
                    first.trim().trim_matches(['"', '\'']).into(),
                )
            })
            .collect())
    }

    /// One index people made, by its name.
    pub(crate) fn index(&self, schema: &str, called: &str) -> Result<Option<ObjectDetails>> {
        let made = self.indexes(schema)?;
        Ok(made
            .into_iter()
            .find(|(_, index, _)| *index.name == *called)
            .map(|(on, index, _)| {
                ObjectDetails::Index(IndexDetails {
                    index,
                    on,
                    on_kind: ObjectKind::Table,
                    comment: None,
                })
            }))
    }

    /// The columns whose values are worked out from others.
    pub(crate) fn generated(&self, schema: &str, table: &str) -> Result<Vec<Box<str>>> {
        if self.is_lake() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT column_name FROM information_schema.columns WHERE table_catalog = {} \
             AND table_schema = {} AND table_name = {} AND is_generated = 'ALWAYS'",
            literal(self.alias()),
            literal(schema),
            literal(table)
        );
        Ok(self
            .read(&sql, 1)?
            .iter()
            .map(|row| text(row, 0).into())
            .collect())
    }

    /// Every sequence of a schema.
    pub(crate) fn sequences(&self, schema: &str) -> Result<ObjectDetails> {
        // A default says which sequence fills a column.
        let sql = format!(
            "SELECT s.sequence_name, s.last_value, \
               CASE WHEN s.increment_by < 0 THEN s.min_value ELSE s.max_value END, \
               s.increment_by, \
               (SELECT min(c.table_name || '.' || c.column_name) FROM duckdb_columns() c \
                 WHERE c.database_name = s.database_name \
                   AND regexp_matches(replace(c.column_default, chr(34), ''), \
                     '^nextval\\(''([^'']*\\.)?' || regexp_escape(s.sequence_name) || '''\\)$')) \
             FROM duckdb_sequences() s WHERE s.database_name = {} AND s.schema_name = {} \
             ORDER BY 1",
            literal(self.alias()),
            literal(schema)
        );
        Ok(ObjectDetails::Sequences(
            self.read(&sql, 5)?
                .iter()
                .map(|row| SequenceInfo {
                    name: text(row, 0).into(),
                    column: owned(row, 4),
                    identity: false,
                    type_name: "BIGINT".into(),
                    last_value: number(row, 1),
                    limit: number(row, 2).unwrap_or(i64::MAX),
                    increment: number(row, 3).unwrap_or(1),
                })
                .collect(),
        ))
    }

    /// A type people made.
    pub(crate) fn made_type(&self, schema: &str, type_name: &str) -> Result<Option<ObjectDetails>> {
        let sql = format!(
            "SELECT comment, to_json(labels), logical_type FROM duckdb_types() \
             WHERE database_name = {} AND schema_name = {} AND type_name = {} AND NOT internal",
            literal(self.alias()),
            literal(schema),
            literal(type_name)
        );
        Ok(self.read(&sql, 3)?.first().map(|row| {
            ObjectDetails::Type(TypeDetails {
                owner: "".into(),
                comment: owned(row, 0),
                shape: if text(row, 2) == "ENUM" {
                    TypeShape::Enum(names_in(text(row, 1)))
                } else {
                    TypeShape::Other
                },
                used_by: Vec::new(),
                similar: Vec::new(),
            })
        }))
    }

    /// How a table's rows are told apart: by its key, else by where a row
    /// is and all it holds. `None` for one with a column of its own called
    /// `rowid`, which hides the other.
    pub(crate) fn row_key(
        &self,
        keys: &Keys,
        columns: &[sequelizer_engine::ColumnDetail],
    ) -> Option<RowKey> {
        if self.is_lake() {
            return Some(crate::table::row_key());
        }
        let type_of = |column: &str| {
            let found = columns.iter().find(|one| *one.name == *column)?;
            Some(KeyColumn {
                name: column.into(),
                type_name: found.type_name.clone(),
            })
        };
        if let Some(primary) = &keys.primary {
            let columns = primary.iter().map(|column| type_of(column));
            return columns
                .collect::<Option<_>>()
                .map(|columns| RowKey { columns });
        }
        let hidden = columns
            .iter()
            .any(|column| column.name.eq_ignore_ascii_case(ROW_ID));
        (!hidden).then(|| RowKey {
            columns: [ROW_ID, ROW_HASH]
                .into_iter()
                .zip(["BIGINT", "UBIGINT"])
                .map(|(name, type_name)| KeyColumn {
                    name: name.into(),
                    type_name: type_name.into(),
                })
                .collect(),
        })
    }
}

/// An index a person made: its table, itself, and its first column.
type Made = (Box<str>, Index, Box<str>);

/// What a table's keys are.
#[derive(Debug, Default)]
pub(crate) struct Keys {
    pub constraints: Vec<Constraint>,
    pub indexes: Vec<Index>,
    pub points_to: Vec<Reference>,
    pub pointed_from: Vec<Reference>,
    pub primary: Option<Vec<Box<str>>>,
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

/// One constraint as `DuckDB` lists it.
struct Told {
    schema: Box<str>,
    table: Box<str>,
    kind: ConstraintKind,
    name: Box<str>,
    text: Box<str>,
    columns: Vec<Box<str>>,
    points_to: Box<str>,
    their_columns: Vec<Box<str>>,
}

impl Told {
    fn of(row: &Row) -> Option<Self> {
        let kind = match text(row, 2) {
            "PRIMARY KEY" => ConstraintKind::PrimaryKey,
            "UNIQUE" => ConstraintKind::Unique,
            "FOREIGN KEY" => ConstraintKind::ForeignKey,
            "CHECK" => ConstraintKind::Check,
            _ => return None,
        };
        Some(Self {
            schema: text(row, 0).into(),
            table: text(row, 1).into(),
            kind,
            name: text(row, 3).into(),
            text: text(row, 4).into(),
            columns: names_in(text(row, 5)),
            points_to: text(row, 6).into(),
            their_columns: names_in(text(row, 7)),
        })
    }

    /// As a table's script says it. `DuckDB` leaves the other table's
    /// schema out.
    fn definition(&self) -> Box<str> {
        if self.kind != ConstraintKind::ForeignKey {
            return self.text.clone();
        }
        format!(
            "FOREIGN KEY {} REFERENCES {}.{} {}",
            listed(&self.columns),
            plain_name(&self.schema),
            plain_name(&self.points_to),
            listed(&self.their_columns)
        )
        .into()
    }

    /// The foreign key as seen from one end, `other` at the other.
    fn end(
        &self,
        other: &str,
        columns: &[Box<str>],
        other_columns: &[Box<str>],
        indexes: &[Made],
    ) -> Reference {
        let first = self.columns.first();
        Reference {
            constraint: self.name.clone(),
            table: other.into(),
            other_schema: self.schema.clone(),
            other_name: other.into(),
            columns: columns.to_vec(),
            other_columns: other_columns.to_vec(),
            indexed: indexes
                .iter()
                .any(|(of, _, on)| **of == *self.table && Some(on) == first),
        }
    }
}

/// The words of a JSON list of them.
fn names_in(list: &str) -> Vec<Box<str>> {
    sequelizer_engine::json::lines(list)
        .into_iter()
        .flatten()
        .filter(|line| line.path.as_ref().is_some_and(|path| path.len() == 1))
        .filter_map(|line| line.scalar?.text().map(Box::from))
        .collect()
}

fn listed(columns: &[Box<str>]) -> String {
    let columns: Vec<String> = columns.iter().map(|column| plain_name(column)).collect();
    format!("({})", columns.join(", "))
}

/// What a generated column is worked out from, without the cast to its own
/// type `DuckDB` puts around it.
pub(crate) fn uncast<'a>(expression: &'a str, type_name: &str) -> &'a str {
    let plain = |name: &str| name.replace(' ', "");
    expression
        .strip_prefix("CAST(")
        .and_then(|rest| rest.strip_suffix(')')?.rsplit_once(" AS "))
        .filter(|(_, to)| plain(to) == plain(type_name))
        .map_or(expression, |(inner, _)| inner)
}

/// Whether the session still answers nothing out of kept figures, which a
/// plan doesn't show: a person may have changed that in a window.
pub(crate) fn figures_are_off(side: &duckdb::Connection) -> Result<bool> {
    let read = read_text(
        side,
        "SELECT current_setting('disabled_optimizers')",
        1,
        Some(1),
    )?;
    Ok(read
        .first()
        .is_some_and(|row| text(row, 0).contains("statistics_propagation")))
}

#[cfg(test)]
mod tests {
    use super::{names_in, uncast};

    #[test]
    fn only_the_cast_to_its_own_type_is_taken_off() {
        let cast = "CAST((a * 1.2) AS DECIMAL(12, 2))";
        assert_eq!(uncast(cast, "DECIMAL(12,2)"), "(a * 1.2)");
        assert_eq!(uncast(cast, "DOUBLE"), cast);
        assert_eq!(uncast("(a + 1)", "BIGINT"), "(a + 1)");
    }

    #[test]
    fn names_are_read_whatever_is_in_them() {
        let names = names_in(r#"["id","a, \"b\"","é"]"#);
        assert_eq!(
            names.iter().map(|name| &**name).collect::<Vec<_>>(),
            ["id", "a, \"b\"", "é"]
        );
        assert!(names_in("").is_empty() && names_in("[]").is_empty());
    }
}
