//! What is in a lake or a file: its schemas, tables, views and macros, each table's
//! columns, sizes and figures. All of it from the catalog; no file of the
//! lake's is read, except by [`Lake::profile`].

use std::collections::BTreeMap;

use sequelizer_context::fits::{ColumnStat, Stats};
use sequelizer_context::{Catalog, Column, Name, Table as Described, TableKind};
use sequelizer_engine::arrival::{Arrival, Held, Listed};
use sequelizer_engine::filter::Family;
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::{About, ColumnDefault, ColumnDetail, Shape, TableDetails, Writes};
use sequelizer_engine::{
    Calls, FunctionDetails, ObjectDetails, SearchPath, ViewColumn, ViewDetails, Volatility,
};
use sequelizer_engine::{Distinct, ObjectKind};
use sequelizer_engine::{Listing, Object, Schema};

use crate::rows::{described, read_text};
use crate::sql::{literal, name};
use crate::{Holds, Lake, Result};

/// One row of a catalog read.
pub(crate) type Row = Box<[Option<Box<str>>]>;

/// A schema and a table in it.
pub(crate) type TableName = (Box<str>, Box<str>);

/// Something that mentions what was looked for.
pub type Mention = (Box<str>, Box<str>, ObjectKind);

pub(crate) fn text(row: &Row, at: usize) -> &str {
    row.get(at).and_then(Option::as_deref).unwrap_or_default()
}

pub(crate) fn owned(row: &Row, at: usize) -> Option<Box<str>> {
    row.get(at)?.as_deref().map(Box::from)
}

pub(crate) fn number<T: std::str::FromStr>(row: &Row, at: usize) -> Option<T> {
    row.get(at)?.as_deref()?.parse().ok()
}

/// Views whose columns are worked out on every catalog read: each is
/// bound on its own, so more would slow the read for little.
const VIEWS_READ: usize = 200;

/// The tables on the database's own page.
const LISTED: usize = 60;

/// Rows a profile looks at, about.
const PROFILED: u64 = 200_000;

impl Lake {
    /// A read of Sequelizer's own, whole values as text.
    pub(crate) fn read(&self, sql: &str, columns: usize) -> Result<Vec<Row>> {
        read_text(&self.side, sql, columns, None)
    }

    /// Something that differs once the lake's structure does.
    pub fn fingerprint(&self) -> Result<Box<str>> {
        if !self.is_lake() {
            return self.file_fingerprint();
        }
        let sql = format!(
            "SELECT schema_version FROM {}.ducklake_snapshot ORDER BY snapshot_id DESC LIMIT 1",
            self.meta()?
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    /// The number of the lake's last change.
    pub(crate) fn newest_snapshot(&self) -> Result<Box<str>> {
        let sql = format!(
            "SELECT max(snapshot_id) FROM {}.ducklake_snapshot",
            self.meta()?
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    /// Everything the explorer lists.
    pub fn objects(&self) -> Result<Listing> {
        let lake = literal(&self.alias);
        let schemas: Vec<Schema> = self
            .read(
                &format!(
                    "SELECT schema_name FROM duckdb_schemas() \
                     WHERE database_name = {lake} ORDER BY schema_name"
                ),
                1,
            )?
            .iter()
            .map(|row| Schema {
                name: text(row, 0).into(),
                owner: "".into(),
                can_create: true,
                busiest: None,
            })
            .collect();
        let sizes = self.sizes()?;
        let objects = self
            .read(
                &format!(
                    "SELECT schema_name, table_name, 'table', estimated_size, NULL \
                       FROM duckdb_tables() WHERE database_name = {lake} AND NOT internal \
                     UNION ALL SELECT schema_name, view_name, 'view', NULL, NULL \
                       FROM duckdb_views() WHERE database_name = {lake} AND NOT internal \
                     UNION ALL SELECT DISTINCT schema_name, \
                         function_name || '(' || array_to_string(parameters, ', ') || ')', \
                         'function', NULL, NULL \
                       FROM duckdb_functions() \
                       WHERE database_name = {lake} AND NOT internal \
                     UNION ALL SELECT schema_name, sequence_name, 'sequence', NULL, NULL \
                       FROM duckdb_sequences() WHERE database_name = {lake} \
                     UNION ALL SELECT schema_name, type_name, 'type', NULL, NULL \
                       FROM duckdb_types() WHERE database_name = {lake} AND NOT internal \
                     UNION ALL SELECT schema_name, index_name, 'index', NULL, table_name \
                       FROM duckdb_indexes() WHERE database_name = {lake}"
                ),
                5,
            )?
            .iter()
            .filter_map(|row| {
                let at = schemas.iter().position(|s| *s.name == *text(row, 0))?;
                let kind = ObjectKind::from_key(text(row, 2))?;
                Some(Object {
                    schema: u32::try_from(at).ok()?,
                    name: text(row, 1).into(),
                    kind,
                    detail: owned(row, 4),
                    rows: number(row, 3),
                    bytes: sizes
                        .get(&(text(row, 0).into(), text(row, 1).into()))
                        .copied(),
                    care: None,
                    extension: None,
                })
            })
            .collect();
        Ok(Listing::new(schemas, objects))
    }

    /// Each table's files, in bytes.
    fn sizes(&self) -> Result<BTreeMap<TableName, u64>> {
        if !self.is_lake() {
            // A file says what a table takes a block at a time: read for
            // the one looked at, not for all.
            return Ok(BTreeMap::new());
        }
        let meta = self.meta()?;
        Ok(self
            .read(
                &format!(
                    "SELECT s.schema_name, t.table_name, sum(f.file_size_bytes)::BIGINT \
                     FROM {meta}.ducklake_data_file f \
                     JOIN {meta}.ducklake_table t ON t.table_id = f.table_id \
                     JOIN {meta}.ducklake_schema s ON s.schema_id = t.schema_id \
                     WHERE f.end_snapshot IS NULL AND t.end_snapshot IS NULL \
                       AND s.end_snapshot IS NULL GROUP BY ALL"
                ),
                3,
            )?
            .iter()
            .map(|row| {
                (
                    (text(row, 0).into(), text(row, 1).into()),
                    number(row, 2).unwrap_or(0),
                )
            })
            .collect())
    }

    /// Tables and views with their columns, for completion, search and
    /// the assistant.
    pub fn catalog(&self) -> Result<Catalog> {
        let lake = literal(&self.alias);
        let mut columns: BTreeMap<TableName, Vec<Column>> = BTreeMap::new();
        for row in &self.read(
            &format!(
                "SELECT schema_name, table_name, column_name, data_type, comment \
                 FROM duckdb_columns() WHERE database_name = {lake} AND NOT internal \
                 ORDER BY schema_name, table_name, column_index"
            ),
            5,
        )? {
            let column = Column::new(text(row, 2), text(row, 3));
            columns
                .entry((text(row, 0).into(), text(row, 1).into()))
                .or_default()
                .push(match owned(row, 4) {
                    Some(comment) => column.with_comment(&comment),
                    None => column,
                });
        }
        let mut views = 0;
        let mut references = self.all_references()?;
        let tables = self
            .read(
                &format!(
                    "SELECT schema_name, table_name, comment, estimated_size, false \
                       FROM duckdb_tables() WHERE database_name = {lake} AND NOT internal \
                     UNION ALL SELECT schema_name, view_name, comment, NULL, true \
                       FROM duckdb_views() WHERE database_name = {lake} AND NOT internal"
                ),
                5,
            )?
            .iter()
            .map(|row| {
                let (schema, table) = (text(row, 0), text(row, 1));
                let is_view = text(row, 4) == "true";
                let columns = if is_view {
                    views += 1;
                    if views <= VIEWS_READ {
                        self.view_columns(schema, table)
                    } else {
                        Vec::new()
                    }
                } else {
                    columns
                        .remove(&(schema.into(), table.into()))
                        .unwrap_or_default()
                };
                let described = Described::new(Name::new(schema, table), columns).with_references(
                    references
                        .remove(&(schema.into(), table.into()))
                        .unwrap_or_default(),
                );
                let described = match owned(row, 2) {
                    Some(comment) => described.with_comment(&comment),
                    None => described,
                };
                let described = match number(row, 3) {
                    Some(rows) => described.with_rows(rows),
                    None => described,
                };
                described.with_kind(if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                })
            })
            .collect();
        Ok(Catalog::new(tables))
    }

    /// A view's columns; none when what it reads is gone.
    fn view_columns(&self, schema: &str, view: &str) -> Vec<Column> {
        described(
            &self.side,
            &format!("SELECT * FROM {}.{}", name(schema), name(view)),
        )
        .map_or_else(
            // What it reads may be gone.
            |_| Vec::new(),
            |columns| {
                columns
                    .iter()
                    .map(|c| Column::new(&c.name, &c.type_name))
                    .collect()
            },
        )
    }

    /// The columns of a table or a view.
    pub fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>> {
        Ok(described(
            &self.side,
            &format!("SELECT * FROM {}.{}", name(schema), name(table)),
        )?
        .iter()
        .map(|c| Column::new(&c.name, &c.type_name))
        .collect())
    }

    /// The lake's own page: its tables, largest first.
    pub fn arrival(&self) -> Result<Arrival> {
        let listing = self.objects()?;
        let mut listed: Vec<Listed> = listing
            .objects()
            .iter()
            .filter(|object| object.kind == ObjectKind::Table)
            .filter_map(|object| {
                Some(Listed {
                    schema: listing.schema_at(object.schema)?.name.clone(),
                    // The listing is let go of below.
                    name: object.name.clone(),
                    rows: object.rows,
                    bytes: object.bytes.unwrap_or(0),
                    reads: 0,
                    readable: true,
                })
            })
            .collect();
        let schemas: Vec<Held> = listing
            .schemas()
            .iter()
            .filter_map(|schema| {
                let mine = || listed.iter().filter(|table| table.schema == schema.name);
                let tables = u64::try_from(mine().count()).ok()?;
                (tables > 0).then(|| Held {
                    name: schema.name.clone(),
                    tables,
                    readable: tables,
                    rows: Some(mine().filter_map(|table| table.rows).sum()),
                    bytes: mine().map(|table| table.bytes).sum(),
                    reads: 0,
                })
            })
            .collect();
        let tables = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        let bytes = match &self.holds {
            Holds::Lake { .. } => listed.iter().map(|table| table.bytes).sum(),
            Holds::File(path) => self.whole_bytes(path)?,
        };
        // Rows kept in the catalog itself have no files yet.
        listed.sort_by(|a, b| (b.bytes, b.rows, &a.name).cmp(&(a.bytes, a.rows, &b.name)));
        listed.truncate(LISTED);
        Ok(Arrival {
            bytes,
            tables,
            readable: tables,
            listed,
            allow: None,
            elsewhere: Vec::new(),
            schemas_in_all: u64::try_from(schemas.len()).unwrap_or(u64::MAX),
            schemas,
        })
    }

    /// Everything about one table but its rows. `None` when it is gone.
    pub fn table(&self, schema: &str, table: &str) -> Result<Option<TableDetails>> {
        let of = format!(
            "database_name = {} AND schema_name = {} AND table_name = {}",
            literal(&self.alias),
            literal(schema),
            literal(table)
        );
        let about = self.read(
            &format!("SELECT comment, estimated_size, table_oid FROM duckdb_tables() WHERE {of}"),
            3,
        )?;
        let Some(about) = about.first() else {
            return Ok(None);
        };
        let nulls: BTreeMap<Box<str>, bool> = self
            .figures(schema, table)?
            .into_iter()
            .map(|figure| (figure.column, figure.nulls))
            .collect();
        let generated = self.generated(schema, table)?;
        let columns: Vec<ColumnDetail> = self
            .read(
                &format!(
                    "SELECT column_name, data_type, is_nullable, column_default, comment \
                     FROM duckdb_columns() WHERE {of} ORDER BY column_index"
                ),
                5,
            )?
            .iter()
            .map(|row| ColumnDetail {
                name: text(row, 0).into(),
                type_name: text(row, 1).into(),
                nullable: text(row, 2) == "true",
                default: owned(row, 3)
                    .filter(|default| !default.eq_ignore_ascii_case("NULL"))
                    .map(|expression| {
                        if generated.iter().any(|column| **column == *text(row, 0)) {
                            ColumnDefault::Generated {
                                expression: crate::file::uncast(&expression, text(row, 1)).into(),
                                stored: false,
                            }
                        } else {
                            ColumnDefault::Expression(expression)
                        }
                    }),
                comment: owned(row, 4),
                // The catalog says whether there are any, not how many.
                null_fraction: (nulls.get(text(row, 0)) == Some(&false)).then_some(0.0),
                distinct: None,
                readable: true,
                updatable: !self.is_only_read,
            })
            .collect();
        let (partitioned, bytes) = if self.is_lake() {
            (
                !self.partitions(schema, table)?.is_empty(),
                self.files_bytes(schema, table)?,
            )
        } else {
            (false, self.table_bytes(schema, table)?)
        };
        let keys = self.keys(schema, table)?;
        Ok(Some(TableDetails {
            about: About {
                owner: "".into(),
                comment: owned(about, 0),
                shape: if partitioned {
                    Shape::Partitioned
                } else {
                    Shape::Plain
                },
                rows: number(about, 1),
                heap_bytes: bytes,
                index_bytes: 0,
                toast_bytes: 0,
                stats_since: None,
                dead_rows: None,
                live_rows: None,
                vacuumed: None,
                analyzed: None,
                tablespace: None,
            },
            columns,
            constraints: keys.constraints,
            indexes: keys.indexes,
            points_to: keys.points_to,
            pointed_from: keys.pointed_from,
            triggers: Vec::new(),
            row_security: false,
            writes: Writes {
                insert: !self.is_only_read,
                delete: !self.is_only_read,
            },
            policies: Vec::new(),
            grants: Vec::new(),
            depends_on: Vec::new(),
            used_by: Vec::new(),
            partitions: None, // on a lake’s Files page
            part_of: None,
        }))
    }

    /// A view or a macro. `None` when it is gone.
    pub fn object(
        &self,
        schema: &str,
        object: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>> {
        let of = format!(
            "database_name = {} AND schema_name = {}",
            literal(&self.alias),
            literal(schema)
        );
        match kind {
            ObjectKind::View => {
                let sql = format!(
                    "SELECT comment, sql FROM duckdb_views() WHERE {of} AND view_name = {}",
                    literal(object)
                );
                Ok(self.read(&sql, 2)?.first().map(|row| {
                    ObjectDetails::View(ViewDetails {
                        owner: "".into(),
                        comment: owned(row, 0),
                        definition: defined(text(row, 1)).into(),
                        columns: self
                            .view_columns(schema, object)
                            .into_iter()
                            .map(|column| ViewColumn {
                                name: column.name,
                                type_name: column.type_name,
                                comment: None,
                            })
                            .collect(),
                        reads: Vec::new(),
                        used_by: Vec::new(),
                        runs_as_owner: None,
                        exposes: Vec::new(),
                    })
                }))
            }
            ObjectKind::Function => {
                let bare = object.split_once('(').map_or(object, |(bare, _)| bare);
                let sql = format!(
                    "SELECT function_type, macro_definition, comment FROM duckdb_functions() \
                     WHERE {of} AND function_name = {} LIMIT 1",
                    literal(bare)
                );
                Ok(self
                    .read(&sql, 3)?
                    .first()
                    .map(|row| ObjectDetails::Function(macro_of(object, row))))
            }
            ObjectKind::Sequence => Ok(Some(self.sequences(schema)?)),
            ObjectKind::Type => self.made_type(schema, object),
            ObjectKind::Index => self.index(schema, object),
            _ => Ok(None),
        }
    }

    /// The views that mention `words`.
    pub fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>> {
        let sql = format!(
            "SELECT schema_name, view_name FROM duckdb_views() \
             WHERE database_name = {} AND NOT internal AND contains(lower(sql), lower({})) \
             ORDER BY ALL LIMIT 50",
            literal(&self.alias),
            literal(words)
        );
        Ok(self
            .read(&sql, 2)?
            .iter()
            .map(|row| (text(row, 0).into(), text(row, 1).into(), ObjectKind::View))
            .collect())
    }

    /// What the catalog keeps of a table's columns.
    fn figures(&self, schema: &str, table: &str) -> Result<Vec<Figure>> {
        if !self.is_lake() {
            return Ok(Vec::new());
        }
        let meta = self.meta()?;
        let sql = format!(
            "SELECT c.column_name, s.contains_null, s.min_value, s.max_value \
             FROM {meta}.ducklake_table_column_stats s \
             JOIN {meta}.ducklake_column c ON c.table_id = s.table_id \
               AND c.column_id = s.column_id AND c.end_snapshot IS NULL \
             JOIN {meta}.ducklake_table t ON t.table_id = s.table_id AND t.end_snapshot IS NULL \
             JOIN {meta}.ducklake_schema h ON h.schema_id = t.schema_id \
               AND h.end_snapshot IS NULL \
             WHERE c.parent_column IS NULL AND h.schema_name = {} AND t.table_name = {}",
            literal(schema),
            literal(table)
        );
        Ok(self
            .read(&sql, 4)?
            .iter()
            .map(|row| Figure {
                column: text(row, 0).into(),
                // Unknown counts as some.
                nulls: row.get(1).and_then(Option::as_deref) != Some("false"),
                low: owned(row, 2),
                high: owned(row, 3),
            })
            .collect())
    }

    /// What the catalog says of columns' values, for telling whether what
    /// is known of them fits here. No row is read.
    pub fn column_stats(&self, asked: &[(Name, Vec<Box<str>>)]) -> Result<BTreeMap<Name, Stats>> {
        asked
            .iter()
            .map(|(table, wanted)| {
                let figures = self.figures(&table.schema, &table.table)?;
                let stats = self
                    .columns(&table.schema, &table.table)?
                    .into_iter()
                    .filter(|column| wanted.contains(&column.name))
                    .map(|column| {
                        let figure = figures.iter().find(|f| f.column == column.name);
                        let bound = |of: fn(&Figure) -> &Option<Box<str>>| {
                            of(figure?).as_deref()?.parse::<f64>().ok()
                        };
                        let stat = ColumnStat {
                            type_name: column.type_name,
                            read: figure.is_some(),
                            distinct: None,
                            nulls: figure.filter(|f| !f.nulls).map(|_| 0.0),
                            common: Vec::new(),
                            low: bound(|f| &f.low),
                            middle: None,
                            high: bound(|f| &f.high),
                            decimals: None,
                        };
                        (column.name, stat)
                    })
                    .collect();
                // The key outlives what was asked.
                Ok((table.clone(), stats))
            })
            .collect()
    }

    /// What a table's columns hold: worked out from its rows, or from a
    /// sample of files when there are many.
    pub fn profile(&self, schema: &str, table: &str) -> Result<Profile> {
        let columns = self.columns(schema, table)?;
        let rows: u64 = self
            .read(
                &format!(
                    "SELECT estimated_size FROM duckdb_tables() WHERE database_name = {} \
                     AND schema_name = {} AND table_name = {}",
                    literal(&self.alias),
                    literal(schema),
                    literal(table)
                ),
                1,
            )?
            .first()
            .and_then(|row| number(row, 0))
            .unwrap_or(0);
        if columns.is_empty() {
            return Ok(Profile {
                columns: Vec::new(),
            });
        }
        let sample = if rows > PROFILED {
            // A whole percent at least: whole pieces of files are taken.
            format!(" TABLESAMPLE system({}%)", (PROFILED * 100 / rows).max(1))
        } else {
            String::new()
        };
        let parts: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(at, column)| profile_part(at, column))
            .collect();
        let sql = format!(
            "WITH s AS MATERIALIZED (SELECT * FROM {}.{}{sample} LIMIT {PROFILED})\n{}",
            name(schema),
            name(table),
            parts.join("\nUNION ALL ")
        );
        Ok(profiled(columns, &self.read(&sql, 4)?))
    }
}

/// What the catalog keeps of one column.
struct Figure {
    column: Box<str>,
    nulls: bool,
    low: Option<Box<str>>,
    high: Option<Box<str>>,
}

/// A view's query, from the statement that made it.
fn defined(sql: &str) -> &str {
    let query = sql.split_once(" AS ").map_or(sql, |(_, query)| query);
    query.trim_end().trim_end_matches(';')
}

fn macro_of(signature: &str, row: &Row) -> FunctionDetails {
    let is_table = text(row, 0) == "table_macro";
    FunctionDetails {
        signature: signature.into(),
        kind: if is_table { "table macro" } else { "macro" }.into(),
        language: "SQL".into(),
        volatility: Volatility::Stable,
        security_definer: false,
        returns: is_table.then(|| "rows".into()),
        owner: "".into(),
        owner_superuser: false,
        comment: owned(row, 2),
        source: owned(row, 1),
        public_execute: false,
        executable_by: None,
        search_path: SearchPath::Own,
        calls: Calls::Unknown,
    }
}

/// One column's lines of a profile: which column, what, a value, a figure.
fn profile_part(at: usize, column: &Column) -> String {
    let c = name(&column.name);
    let mut part = format!(
        "SELECT {at}, 'nulls', NULL, (count(*) FILTER ({c} IS NULL) / greatest(count(*), 1))::DOUBLE FROM s \
         UNION ALL SELECT {at}, 'distinct', NULL, approx_count_distinct({c})::DOUBLE FROM s \
         UNION ALL SELECT {at}, 'width', NULL, avg(strlen(CAST({c} AS VARCHAR)))::DOUBLE FROM s \
         UNION ALL (SELECT {at}, 'common', left(CAST({c} AS VARCHAR), 200), \
           (count(*) / (SELECT count(*) FROM s))::DOUBLE FROM s WHERE {c} IS NOT NULL \
           GROUP BY 3 HAVING count(*) > 1 ORDER BY 4 DESC, 3 LIMIT 10)"
    );
    let family = Family::of(&column.type_name);
    let bounds = match family {
        Family::Number => Some(format!("{c}::DOUBLE")),
        Family::Time => Some(format!("epoch({c})::DOUBLE")),
        _ => None,
    };
    let more = match (bounds, family) {
        (Some(value), _) => format!(
            " UNION ALL SELECT {at}, 'bound', NULL, unnest(quantile_disc({value}, \
             [0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, \
             0.75, 0.8, 0.85, 0.9, 0.95, 1])) FROM s"
        ),
        (None, Family::Text) => format!(
            " UNION ALL SELECT {at}, 'first', left(min({c}::VARCHAR), 200), 0 FROM s \
             UNION ALL SELECT {at}, 'last', left(max({c}::VARCHAR), 200), 0 FROM s"
        ),
        _ => String::new(),
    };
    part.push_str(&more);
    part
}

fn profiled(columns: Vec<Column>, rows: &[Row]) -> Profile {
    let columns = columns
        .into_iter()
        .enumerate()
        .map(|(at, column)| {
            let of = |what: &'static str| {
                rows.iter()
                    .filter(move |row| number(row, 0) == Some(at) && text(row, 1) == what)
            };
            let one = |what| of(what).next();
            let figure = |what| one(what).and_then(|row| number::<f64>(row, 3));
            let mut bounds: Vec<f64> = of("bound").filter_map(|row| number(row, 3)).collect();
            bounds.sort_by(f64::total_cmp);
            let spread = match Family::of(&column.type_name) {
                Family::Number if bounds.len() > 1 => Spread::Numbers(bounds),
                Family::Time if bounds.len() > 1 => Spread::Times(bounds),
                _ => match (
                    one("first").and_then(|row| owned(row, 2)),
                    one("last").and_then(|row| owned(row, 2)),
                ) {
                    (Some(first), Some(last)) => Spread::Ordered { first, last },
                    _ => Spread::None,
                },
            };
            ColumnProfile {
                name: column.name,
                type_name: column.type_name,
                null_fraction: one("nulls").and_then(|row| number(row, 3)).unwrap_or(0.0),
                distinct: figure("distinct").map(Distinct::Count),
                width: one("width")
                    .and_then(|row| text(row, 3).split('.').next()?.parse().ok())
                    .unwrap_or(0),
                common: of("common")
                    .filter_map(|row| Some((owned(row, 2)?, number(row, 3)?)))
                    .collect(),
                spread,
            }
        })
        .collect();
    Profile { columns }
}

#[cfg(test)]
mod tests {
    use super::defined;

    #[test]
    fn a_view_is_shown_as_its_query() {
        assert_eq!(
            defined("CREATE VIEW sales.paid AS SELECT * FROM sales.orders;"),
            "SELECT * FROM sales.orders"
        );
    }
}
