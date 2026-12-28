//! What is in a file: its tables and views, their columns and figures.
//! `SQLite` keeps few figures, so a table's rows are counted where that is
//! quick, and not known where it isn't.

use std::collections::BTreeMap;
use std::time::Duration;

use sequelizer_context::fits::{ColumnStat, Stats};
use sequelizer_context::{
    Catalog, Column, Name, Reference as Pointer, Table as Described, TableKind,
};
use sequelizer_engine::arrival::{Arrival, Held, Listed};
use sequelizer_engine::filter::Family;
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::{
    About, ColumnDefault, ColumnDetail, Distinct, Index, IndexDetails, IndexKind, Listing, Object,
    ObjectDetails, ObjectKind, Schema, Shape, TableDetails, Trigger, TriggerDetails, ViewColumn,
    ViewDetails, Writes,
};

use crate::keys::{Keys, POINTS, blank_index, fills_itself, listed, points, triggers};
use crate::source::{Database, Named, Row, Source};
use crate::sql::{ANY, literal, name};
use crate::{MAIN, Result, parse};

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

/// The tables on the database's own page.
const LISTED: usize = 60;

/// Rows a profile looks at, about, and in how many places of the table.
const PROFILED: u64 = 100_000;
const PLACES: u64 = 50;

/// How long one column's figures may take.
const PROFILING: Duration = Duration::from_secs(10);

/// The file's tables and views: not what `SQLite` keeps for itself, nor
/// the tables a full-text index is made of.
const OWN: &str = "schema = 'main' AND type IN ('table', 'view', 'virtual') \
                   AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
                   AND name NOT LIKE 'libsql\\_%' ESCAPE '\\' \
                   AND name NOT IN (SELECT i.name || '_shadow' FROM sqlite_schema i \
                   WHERE i.type = 'index' AND i.sql LIKE '%libsql\\_vector\\_idx%' ESCAPE '\\')";

/// Every trigger, called by its name and its table's, with its statement.
const ALL_TRIGGERS: &str = "SELECT name || ' on ' || tbl_name, sql FROM sqlite_schema \
                            WHERE type = 'trigger' ORDER BY name";

/// The trigger called that, as a table's are read; then its table, and
/// whether that is a view.
fn trigger_sql(called: &str) -> String {
    format!(
        "SELECT g.name, g.sql, g.tbl_name, t.type FROM sqlite_schema g \
         LEFT JOIN sqlite_schema t ON t.name = g.tbl_name COLLATE NOCASE \
         AND t.type IN ('table', 'view') \
         WHERE g.type = 'trigger' AND g.name || ' on ' || g.tbl_name = {}",
        literal(called)
    )
}

/// The indexes people made, each with its table: not the ones behind a
/// key, nor those of the tables a vector index is made of.
const ALL_INDEXES: &str = "SELECT name, tbl_name FROM sqlite_schema \
                           WHERE type = 'index' AND sql IS NOT NULL \
                           AND name NOT LIKE 'libsql\\_%' ESCAPE '\\' \
                           AND tbl_name NOT LIKE 'libsql\\_%' ESCAPE '\\' \
                           AND tbl_name NOT IN (SELECT i.name || '_shadow' FROM sqlite_schema i \
                           WHERE i.type = 'index' AND i.sql LIKE '%libsql\\_vector\\_idx%' ESCAPE '\\') \
                           ORDER BY name";

/// The database's tables and views, or the one called `only`.
pub(crate) fn named_sql(only: Option<&str>) -> String {
    let only = only.map_or_else(String::new, |only| format!(" AND name = {}", literal(only)));
    format!("SELECT name, type, wr FROM pragma_table_list WHERE {OWN}{only} ORDER BY name")
}

pub(crate) fn named(rows: &[Row]) -> Vec<Named> {
    rows.iter()
        .map(|row| Named {
            name: text(row, 0).into(),
            is_view: text(row, 1) == "view",
            has_rowid: text(row, 2) != "1",
        })
        .collect()
}

fn typed(type_name: &str) -> &str {
    if type_name.is_empty() { ANY } else { type_name }
}

impl<S: Source> Database<S> {
    /// Something that differs once the file's structure does.
    pub fn fingerprint(&self) -> Result<Box<str>> {
        Ok(self
            .source
            .read("SELECT schema_version FROM pragma_schema_version")?
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    fn named(&self) -> Result<Vec<Named>> {
        Ok(named(&self.source.read(&named_sql(None))?))
    }

    /// Everything the explorer lists: the tables and views, what runs by
    /// itself when they change, and their indexes.
    pub fn objects(&self) -> Result<Listing> {
        let (schema, tables) = self.tables_and_views()?;
        let read = self
            .source
            .read_together(&[ALL_TRIGGERS.to_owned(), ALL_INDEXES.to_owned()])?;
        let [triggers, indexes] = read.as_slice() else {
            return Ok(Listing::new(vec![schema], tables));
        };
        let triggers = triggers.iter().map(|row| Object {
            schema: 0,
            name: text(row, 0).into(),
            kind: ObjectKind::Trigger,
            detail: Some(parse::trigger(text(row, 1)).event.to_lowercase().into()),
            rows: None,
            bytes: None,
            care: None,
            extension: None,
        });
        let indexes = indexes.iter().map(|row| Object {
            schema: 0,
            name: text(row, 0).into(),
            kind: ObjectKind::Index,
            detail: owned(row, 1),
            rows: None,
            bytes: None,
            care: None,
            extension: None,
        });
        let objects = tables.into_iter().chain(triggers).chain(indexes).collect();
        Ok(Listing::new(vec![schema], objects))
    }

    fn tables_and_views(&self) -> Result<(Schema, Vec<Object>)> {
        let named = self.named()?;
        let tables: Vec<&Named> = named.iter().filter(|one| !one.is_view).collect();
        let counts = self.source.counts(&tables)?;
        let objects = named
            .into_iter()
            .map(|one| Object {
                schema: 0,
                rows: counts.get(&one.name).copied().filter(|_| !one.is_view),
                name: one.name,
                kind: if one.is_view {
                    ObjectKind::View
                } else {
                    ObjectKind::Table
                },
                detail: None,
                bytes: None,
                care: None,
                extension: None,
            })
            .collect();
        let schema = Schema {
            name: MAIN.into(),
            owner: "".into(),
            can_create: self.source.can_write()?,
            busiest: None,
        };
        Ok((schema, objects))
    }

    /// The columns of a table or a view; none for a view of something that
    /// is gone.
    pub fn columns(&self, _schema: &str, table: &str) -> Result<Vec<Column>> {
        let sql = format!(
            "SELECT name, type FROM pragma_table_xinfo({}) WHERE hidden <> 1 ORDER BY cid",
            literal(table)
        );
        Ok(self
            .source
            .read(&sql)?
            .iter()
            .map(|row| Column::new(text(row, 0), typed(text(row, 1))))
            .collect())
    }

    /// Every table's and view's columns in one read; `None` where one of
    /// them can't be read, which fails them all.
    fn all_columns(&self) -> Option<BTreeMap<Box<str>, Vec<Column>>> {
        let sql = format!(
            "SELECT t.name, c.name, c.type FROM (SELECT name FROM pragma_table_list WHERE {OWN}) t, \
             pragma_table_xinfo(t.name) c WHERE c.hidden <> 1 ORDER BY t.name, c.cid"
        );
        let mut all: BTreeMap<Box<str>, Vec<Column>> = BTreeMap::new();
        for row in &self.source.read(&sql).ok()? {
            let column = Column::new(text(row, 1), typed(text(row, 2)));
            match all.get_mut(text(row, 0)) {
                Some(columns) => columns.push(column),
                None => {
                    all.insert(text(row, 0).into(), vec![column]);
                }
            }
        }
        Some(all)
    }

    /// Tables and views with their columns, for completion, search and
    /// the assistant.
    pub fn catalog(&self) -> Result<Catalog> {
        let (_, objects) = self.tables_and_views()?;
        let mut references: BTreeMap<Box<str>, Vec<Pointer>> = BTreeMap::new();
        for points in points(&self.source.read(POINTS)?) {
            let target = Name::new(MAIN, &points.to);
            references.entry(points.table).or_default().push(Pointer {
                columns: points.columns.into(),
                target,
                target_columns: points.their_columns.into(),
            });
        }
        let mut all = self.all_columns();
        let tables = objects
            .iter()
            .map(|object| {
                let columns = match &mut all {
                    Some(all) => all.remove(&object.name).unwrap_or_default(),
                    // What a view reads, or what a virtual table is made
                    // with, may be gone.
                    None => self.columns(MAIN, &object.name).unwrap_or_default(),
                };
                let described = Described::new(Name::new(MAIN, &object.name), columns)
                    .with_references(references.remove(&object.name).unwrap_or_default());
                let described = match object.rows {
                    Some(rows) => described.with_rows(rows),
                    None => described,
                };
                described.with_kind(if object.kind == ObjectKind::View {
                    TableKind::View
                } else {
                    TableKind::Table
                })
            })
            .collect();
        Ok(Catalog::new(tables))
    }

    /// The file's own page: its tables, the one with most rows first.
    pub fn arrival(&self) -> Result<Arrival> {
        let (_, objects) = self.tables_and_views()?;
        let mut listed: Vec<Listed> = objects
            .into_iter()
            .filter(|object| object.kind == ObjectKind::Table)
            .map(|object| Listed {
                schema: MAIN.into(),
                name: object.name,
                rows: object.rows,
                bytes: 0,
                reads: 0,
                readable: true,
            })
            .collect();
        let tables = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        let bytes = self.source.bytes();
        let schemas = if listed.is_empty() {
            Vec::new()
        } else {
            vec![Held {
                name: MAIN.into(),
                tables,
                readable: tables,
                rows: Some(listed.iter().filter_map(|table| table.rows).sum()),
                bytes,
                reads: 0,
            }]
        };
        // One not counted in time is a large one.
        listed.sort_by(|a, b| {
            let rows = |table: &Listed| table.rows.unwrap_or(u64::MAX);
            (rows(b), &a.name).cmp(&(rows(a), &b.name))
        });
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

    /// Everything about one table but its rows.
    /// `listed` is its columns, as [`details_sql`] reads them.
    pub(crate) fn details(
        &self,
        of: &Named,
        keys: &Keys,
        listed: &[Row],
        triggers: Vec<Trigger>,
    ) -> Result<TableDetails> {
        let writable = self.source.can_write()?;
        let columns: Vec<ColumnDetail> = listed
            .iter()
            .map(|row| {
                let (column, type_name) = (text(row, 0), text(row, 1));
                let generated = keys
                    .written
                    .generated
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(column));
                ColumnDetail {
                    name: column.into(),
                    type_name: typed(type_name).into(),
                    // A number the table gives by itself is never missing.
                    nullable: text(row, 2) != "1" && !fills_itself(keys, column, type_name),
                    default: match (text(row, 4), generated) {
                        ("2" | "3", said) => Some(ColumnDefault::Generated {
                            expression: said.map_or("", |(_, from)| from).into(),
                            stored: text(row, 4) == "3",
                        }),
                        _ if fills_itself(keys, column, type_name) => {
                            Some(ColumnDefault::Identity { always: false })
                        }
                        _ => owned(row, 3)
                            .filter(|default| !default.eq_ignore_ascii_case("NULL"))
                            .map(ColumnDefault::Expression),
                    },
                    comment: None,
                    null_fraction: None,
                    distinct: None,
                    readable: true,
                    updatable: writable,
                }
            })
            .collect();
        let sizes = self.source.sizes(&of.name);
        let size_of = |name: &str| {
            let found = sizes.iter().find(|(of, _)| of.eq_ignore_ascii_case(name));
            found.map_or(0, |(_, bytes)| *bytes)
        };
        let mut indexes = keys.indexes.clone();
        for index in &mut indexes {
            index.bytes = size_of(&index.name);
        }
        Ok(TableDetails {
            about: About {
                owner: "".into(),
                comment: None,
                shape: Shape::Plain,
                rows: self.source.counts(&[of])?.remove(&of.name),
                heap_bytes: size_of(&of.name),
                index_bytes: sizes
                    .values()
                    .sum::<u64>()
                    .saturating_sub(size_of(&of.name)),
                toast_bytes: 0,
                stats_since: None,
                dead_rows: None,
                live_rows: None,
                vacuumed: None,
                analyzed: None,
                tablespace: None,
            },
            columns,
            // The key is read from them once more, for the rows.
            constraints: keys.constraints.clone(),
            indexes,
            points_to: keys.points_to.clone(),
            pointed_from: keys.pointed_from.clone(),
            triggers,
            row_security: false,
            writes: Writes {
                insert: writable,
                delete: writable,
            },
            policies: Vec::new(),
            grants: Vec::new(),
            depends_on: Vec::new(),
            used_by: Vec::new(),
            partitions: None,
            part_of: None,
        })
    }

    /// A view, a trigger or an index. `None` when it is gone.
    pub fn object(
        &self,
        schema: &str,
        object: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>> {
        if kind == ObjectKind::Trigger {
            return self.trigger(object);
        }
        if kind == ObjectKind::Index {
            return self.index(object);
        }
        if kind != ObjectKind::View {
            return Ok(None);
        }
        let made = self.source.read(&made_sql(object))?;
        let Some(sql) = made.first().and_then(|row| owned(row, 0)) else {
            return Ok(None);
        };
        Ok(Some(ObjectDetails::View(ViewDetails {
            owner: "".into(),
            comment: None,
            definition: parse::view(&sql).into(),
            columns: self
                .columns(schema, object)
                // What it reads may be gone.
                .unwrap_or_default()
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
        })))
    }

    fn index(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let called = literal(called);
        let read = self.source.read_together(&[
            format!(
                "SELECT i.name, i.sql, i.tbl_name, (SELECT l.\"unique\" \
                   FROM pragma_index_list(i.tbl_name) l WHERE l.name = i.name) \
                 FROM sqlite_schema i WHERE i.type = 'index' AND i.name = {called}"
            ),
            format!("SELECT name FROM pragma_index_info({called}) ORDER BY seqno"),
        ])?;
        let [found, columns] = read.as_slice() else {
            return Ok(None);
        };
        let Some(row) = found.first() else {
            return Ok(None);
        };
        let columns: Vec<Box<str>> = columns
            .iter()
            .map(|row| owned(row, 0).unwrap_or_else(|| "(expression)".into()))
            .collect();
        let on = text(row, 2);
        Ok(Some(ObjectDetails::Index(IndexDetails {
            index: Index {
                name: text(row, 0).into(),
                definition: listed(&columns).into(),
                statement: text(row, 1).into(),
                kind: if text(row, 3) == "1" {
                    IndexKind::Unique
                } else {
                    IndexKind::Plain
                },
                bytes: self
                    .source
                    .sizes(on)
                    .get(text(row, 0))
                    .copied()
                    .unwrap_or_default(),
                ..blank_index()
            },
            on: on.into(),
            on_kind: ObjectKind::Table,
            comment: None,
        })))
    }

    fn trigger(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let rows = self.source.read(&trigger_sql(called))?;
        let Some(trigger) = triggers(&rows).pop() else {
            return Ok(None);
        };
        let row = rows.first();
        Ok(Some(ObjectDetails::Trigger(TriggerDetails {
            trigger,
            on: row.and_then(|row| owned(row, 2)).unwrap_or_default(),
            on_kind: if row.is_some_and(|row| text(row, 3) == "view") {
                ObjectKind::View
            } else {
                ObjectKind::Table
            },
            comment: None,
            runs: None,
        })))
    }

    /// The views that mention `words`.
    pub fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>> {
        let sql = format!(
            "SELECT name FROM sqlite_schema WHERE type = 'view' \
             AND instr(lower(sql), lower({})) > 0 ORDER BY name LIMIT 50",
            literal(words)
        );
        Ok(self
            .source
            .read(&sql)?
            .iter()
            .map(|row| (MAIN.into(), text(row, 0).into(), ObjectKind::View))
            .collect())
    }

    /// What is kept of columns' values, for telling whether what is known
    /// of them fits here: their types. No row is read.
    pub fn column_stats(&self, asked: &[(Name, Vec<Box<str>>)]) -> Result<BTreeMap<Name, Stats>> {
        asked
            .iter()
            .map(|(table, wanted)| {
                let stats = self
                    .columns(&table.schema, &table.table)?
                    .into_iter()
                    .filter(|column| wanted.contains(&column.name))
                    .map(|column| {
                        let stat = ColumnStat {
                            type_name: column.type_name,
                            read: false,
                            distinct: None,
                            nulls: None,
                            common: Vec::new(),
                            low: None,
                            middle: None,
                            high: None,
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

    /// The rows a profile looks at: all of a small table, else runs of
    /// rows from all over it, found by their numbers without reading what
    /// is between.
    fn sample(&self, table: &str) -> String {
        let relation = name(table);
        let ends = self
            .source
            .read(&format!("SELECT min(rowid), max(rowid) FROM {relation}"))
            // One without row numbers is read from its start.
            .unwrap_or_default();
        let end = |at| ends.first().and_then(|row| number::<i64>(row, at));
        let (Some(low), Some(high)) = (end(0), end(1)) else {
            return format!("SELECT * FROM {relation} LIMIT {PROFILED}");
        };
        let apart = high.abs_diff(low) / PLACES;
        if apart <= PROFILED / PLACES {
            return format!("SELECT * FROM {relation} LIMIT {PROFILED}");
        }
        let run = PROFILED / PLACES;
        format!(
            "SELECT t.* FROM (WITH RECURSIVE p(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM p \
               WHERE n + 1 < {PLACES}) SELECT {low} + n * {apart} AS at FROM p) \
             CROSS JOIN {relation} t ON t.rowid BETWEEN at AND at + {run} - 1"
        )
    }

    /// What a table's columns hold: worked out from its rows, or from some
    /// of them where there are many.
    pub fn profile(&self, schema: &str, table: &str) -> Result<Profile> {
        let sample = self.sample(table);
        let columns = self
            .columns(schema, table)?
            .into_iter()
            .map(|column| {
                let sql = profile_sql(&column, &sample);
                let rows = self.source.read_within(&sql, PROFILING)?;
                Ok(profiled(column, &rows.unwrap_or_default()))
            })
            .collect::<Result<_>>()?;
        Ok(Profile { columns })
    }
}

/// The statement that made a table or a view.
pub(crate) fn made_sql(table: &str) -> String {
    format!(
        "SELECT sql FROM sqlite_schema WHERE type IN ('table', 'view') AND name = {}",
        literal(table)
    )
}

/// What a table's columns are, for its page.
pub(crate) fn details_sql(table: &str) -> String {
    format!(
        "SELECT name, type, \"notnull\", dflt_value, hidden FROM pragma_table_xinfo({}) \
         WHERE hidden <> 1 ORDER BY cid",
        literal(table)
    )
}

/// One column's lines of a profile: what, a value, a figure.
fn profile_sql(column: &Column, sample: &str) -> String {
    let c = name(&column.name);
    let family = Family::of(&column.type_name);
    let bounds = match family {
        Family::Number => Some("CAST(v AS REAL)"),
        // `auto` reads a number too: a day count, or seconds since 1970.
        Family::Time => Some("unixepoch(v, 'auto')"),
        _ => None,
    };
    let more = match (bounds, family) {
        (Some(value), _) => format!(
            ", o AS (SELECT {value} AS b FROM s WHERE v IS NOT NULL), \
             r AS (SELECT b, row_number() OVER (ORDER BY b) - 1 AS n, count(*) OVER () - 1 AS last \
               FROM o WHERE b IS NOT NULL) \
             SELECT 'bound', NULL, b FROM r WHERE n IN (0, last) \
               OR n * 20 / last > (n - 1) * 20 / last UNION ALL "
        ),
        (None, Family::Text) => " SELECT 'first', substr(min(v), 1, 200), 0 FROM s \
              UNION ALL SELECT 'last', substr(max(v), 1, 200), 0 FROM s UNION ALL "
            .to_owned(),
        _ => " ".to_owned(),
    };
    format!(
        "WITH s AS MATERIALIZED (SELECT {c} AS v FROM ({sample})){more}\
         SELECT 'nulls', NULL, avg(v IS NULL) FROM s \
         UNION ALL SELECT 'distinct', NULL, count(DISTINCT v) FROM s \
         UNION ALL SELECT 'width', NULL, avg(octet_length(v)) FROM s \
         UNION ALL SELECT * FROM (SELECT 'common', substr(CAST(v AS TEXT), 1, 200), \
             count(*) * 1.0 / (SELECT count(*) FROM s) FROM s WHERE v IS NOT NULL \
             GROUP BY v HAVING count(*) > 1 ORDER BY 3 DESC, 2 LIMIT 10)"
    )
}

fn profiled(column: Column, rows: &[Row]) -> ColumnProfile {
    let of = |what: &'static str| rows.iter().filter(move |row| text(row, 0) == what);
    let figure = |what| of(what).next().and_then(|row| number::<f64>(row, 2));
    let mut bounds: Vec<f64> = of("bound").filter_map(|row| number(row, 2)).collect();
    bounds.sort_by(f64::total_cmp);
    let word = |what| of(what).next().and_then(|row| owned(row, 1));
    let spread = match Family::of(&column.type_name) {
        Family::Number if bounds.len() > 1 => Spread::Numbers(bounds),
        Family::Time if bounds.len() > 1 => Spread::Times(bounds),
        _ => match (word("first"), word("last")) {
            (Some(first), Some(last)) => Spread::Ordered { first, last },
            _ => Spread::None,
        },
    };
    ColumnProfile {
        name: column.name,
        type_name: column.type_name,
        null_fraction: of("nulls")
            .next()
            .and_then(|row| number(row, 2))
            .unwrap_or(0.0),
        distinct: figure("distinct").map(Distinct::Count),
        width: of("width")
            .next()
            .and_then(|row| text(row, 2).split('.').next()?.parse().ok())
            .unwrap_or(0),
        common: of("common")
            .filter_map(|row| Some((owned(row, 1)?, number(row, 2)?)))
            .collect(),
        spread,
    }
}
