//! What is in a file: its tables and views, their columns and figures.
//! `SQLite` keeps few figures, so a table's rows are counted where that is
//! quick, and not known where it isn't.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sequelizer_context::fits::{ColumnStat, Stats};
use sequelizer_context::{
    Catalog, Column, Name, Reference as Pointer, Table as Described, TableKind,
};
use sequelizer_engine::arrival::{Arrival, Held, Listed};
use sequelizer_engine::filter::Family;
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::{
    About, ColumnDefault, ColumnDetail, Distinct, Listing, Object, ObjectDetails, ObjectKind,
    Schema, Shape, TableDetails, ViewColumn, ViewDetails, Writes,
};

use crate::keys::{Keys, count, fills_itself};
use crate::rows::read_text;
use crate::sql::{ANY, literal, name};
use crate::{MAIN, Result, Sqlite, parse, within};

/// One row of a read of Sequelizer's own.
pub(crate) type Row = Box<[Option<Box<str>>]>;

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

/// How long counting every table's rows may take, all together.
const COUNTING: Duration = Duration::from_millis(150);

/// How long measuring one table's pages may take.
const MEASURING: Duration = Duration::from_millis(100);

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
                   AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'";

fn typed(type_name: &str) -> &str {
    if type_name.is_empty() { ANY } else { type_name }
}

impl Sqlite {
    /// A read of Sequelizer's own, whole values as text.
    pub(crate) fn read(&self, sql: &str) -> Result<Vec<Row>> {
        read_text(&self.side, sql, None)
    }

    /// Something that differs once the file's structure does.
    pub fn fingerprint(&self) -> Result<Box<str>> {
        Ok(self
            .read("PRAGMA schema_version")?
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    /// Each table and view by name, and whether it is a view.
    fn named(&self) -> Result<Vec<(Box<str>, bool)>> {
        let sql = format!("SELECT name, type FROM pragma_table_list WHERE {OWN} ORDER BY name");
        Ok(self
            .read(&sql)?
            .iter()
            .map(|row| (text(row, 0).into(), text(row, 1) == "view"))
            .collect())
    }

    /// What the last `ANALYZE` counted: a table's rows are the first
    /// figure of any of its indexes.
    fn analyzed(&self) -> Result<BTreeMap<Box<str>, u64>> {
        if self
            .read("SELECT 1 FROM sqlite_schema WHERE name = 'sqlite_stat1'")?
            .is_empty()
        {
            return Ok(BTreeMap::new());
        }
        // One for some of a table's rows says too few.
        let sql = "SELECT s.tbl, max(CAST(s.stat AS INTEGER)) FROM sqlite_stat1 s GROUP BY s.tbl";
        Ok(self
            .read(sql)?
            .iter()
            .filter_map(|row| Some((owned(row, 0)?, number(row, 1)?)))
            .collect())
    }

    /// Each table's rows: counted while that is quick, else as the last
    /// `ANALYZE` had them.
    fn counts(&self, tables: &[&str]) -> Result<BTreeMap<Box<str>, u64>> {
        let mut counts = self.analyzed()?;
        let started = Instant::now();
        for table in tables {
            let Some(left) = COUNTING.checked_sub(started.elapsed()) else {
                break;
            };
            if let Some(rows) = self.count_within(table, left) {
                counts.insert((*table).into(), rows);
            }
        }
        Ok(counts)
    }

    /// The table's rows, if they are counted by then.
    pub(crate) fn count_within(&self, table: &str, limit: Duration) -> Option<u64> {
        let sql = format!("SELECT count(*) FROM {}", name(table));
        // A table of a kind this SQLite doesn't have can't be counted.
        within(&self.side, limit, || self.read(&sql))
            .ok()
            .flatten()
            .map(|rows| count(&rows))
    }

    /// The bytes of a table and of each of its indexes, by name: every page
    /// of theirs is looked at, so nothing where that takes too long.
    fn sizes(&self, table: &str) -> BTreeMap<Box<str>, u64> {
        let sql = format!(
            "SELECT s.name, (SELECT sum(d.pgsize) FROM dbstat d \
             WHERE d.name = s.name AND d.aggregate = 1) \
             FROM sqlite_schema s WHERE s.rootpage > 0 AND s.tbl_name = {} COLLATE NOCASE",
            literal(table)
        );
        let read = within(&self.side, MEASURING, || self.read(&sql));
        // It is worth knowing, and nothing to fail over.
        let rows = read.ok().flatten().unwrap_or_default();
        rows.iter()
            .map(|row| (text(row, 0).into(), number(row, 1).unwrap_or(0)))
            .collect()
    }

    /// Everything the explorer lists.
    pub fn objects(&self) -> Result<Listing> {
        let named = self.named()?;
        let tables: Vec<&str> = named
            .iter()
            .filter(|(_, is_view)| !is_view)
            .map(|(name, _)| &**name)
            .collect();
        let counts = self.counts(&tables)?;
        let objects = named
            .into_iter()
            .map(|(name, is_view)| Object {
                schema: 0,
                rows: counts.get(&name).copied().filter(|_| !is_view),
                name,
                kind: if is_view {
                    ObjectKind::View
                } else {
                    ObjectKind::Table
                },
                detail: None,
                bytes: None,
                care: None,
            })
            .collect();
        let schema = Schema {
            name: MAIN.into(),
            owner: "".into(),
            can_create: !self.person.is_readonly(MAIN)?,
            busiest: None,
        };
        Ok(Listing::new(vec![schema], objects))
    }

    /// The columns of a table or a view; none for a view of something that
    /// is gone.
    pub fn columns(&self, _schema: &str, table: &str) -> Result<Vec<Column>> {
        let sql = format!(
            "SELECT name, type FROM pragma_table_xinfo({}) WHERE hidden <> 1 ORDER BY cid",
            literal(table)
        );
        Ok(self
            .read(&sql)?
            .iter()
            .map(|row| Column::new(text(row, 0), typed(text(row, 1))))
            .collect())
    }

    /// Tables and views with their columns, for completion, search and
    /// the assistant.
    pub fn catalog(&self) -> Result<Catalog> {
        let listing = self.objects()?;
        let mut references: BTreeMap<Box<str>, Vec<Pointer>> = BTreeMap::new();
        for points in self.points(None)? {
            let target = Name::new(MAIN, &points.to);
            references.entry(points.table).or_default().push(Pointer {
                columns: points.columns.into(),
                target,
                target_columns: points.their_columns.into(),
            });
        }
        let tables = listing
            .objects()
            .iter()
            .map(|object| {
                // What a view reads, or what a virtual table is made with,
                // may be gone.
                let columns = self.columns(MAIN, &object.name).unwrap_or_default();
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
        let listing = self.objects()?;
        let mut listed: Vec<Listed> = listing
            .objects()
            .iter()
            .filter(|object| object.kind == ObjectKind::Table)
            .map(|object| Listed {
                schema: MAIN.into(),
                // The listing is let go of below.
                name: object.name.clone(),
                rows: object.rows,
                bytes: 0,
                reads: 0,
                readable: true,
            })
            .collect();
        let tables = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        let bytes = self.bytes();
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

    /// The statement that made a table or a view. `None` when it is gone.
    pub(crate) fn made(&self, table: &str) -> Result<Option<Box<str>>> {
        let sql = format!(
            "SELECT sql FROM sqlite_schema WHERE type IN ('table', 'view') AND name = {}",
            literal(table)
        );
        Ok(self.read(&sql)?.first().and_then(|row| owned(row, 0)))
    }

    /// Everything about one table but its rows.
    pub(crate) fn details(&self, table: &str, keys: &Keys) -> Result<TableDetails> {
        let sql = format!(
            "SELECT name, type, \"notnull\", dflt_value, hidden FROM pragma_table_xinfo({}) \
             WHERE hidden <> 1 ORDER BY cid",
            literal(table)
        );
        let writable = !self.person.is_readonly(MAIN)?;
        let columns: Vec<ColumnDetail> = self
            .read(&sql)?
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
        let sizes = self.sizes(table);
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
                rows: self.counts(&[table])?.remove(table),
                heap_bytes: size_of(table),
                index_bytes: sizes.values().sum::<u64>().saturating_sub(size_of(table)),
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
            triggers: self.triggers(table)?,
            row_security: false,
            writes: Writes {
                insert: writable,
                delete: writable,
            },
            policies: Vec::new(),
            grants: Vec::new(),
            depends_on: Vec::new(),
            used_by: Vec::new(),
        })
    }

    /// A view. `None` when it is gone.
    pub fn object(
        &self,
        schema: &str,
        object: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>> {
        if kind != ObjectKind::View {
            return Ok(None);
        }
        let Some(sql) = self.made(object)? else {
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

    /// The views that mention `words`.
    pub fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>> {
        let sql = format!(
            "SELECT name FROM sqlite_schema WHERE type = 'view' \
             AND instr(lower(sql), lower({})) > 0 ORDER BY name LIMIT 50",
            literal(words)
        );
        Ok(self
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
                let rows = within(&self.side, PROFILING, || self.read(&sql))?;
                Ok(profiled(column, &rows.unwrap_or_default()))
            })
            .collect::<Result<_>>()?;
        Ok(Profile { columns })
    }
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
