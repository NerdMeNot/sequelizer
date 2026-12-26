//! What is in a database: its tables, views, functions, triggers, events
//! and sequences, their columns and figures, from the server's own lists.

use std::collections::BTreeMap;
use std::time::Duration;

use sequelizer_context::fits::{ColumnStat, Stats};
use sequelizer_context::{
    Catalog, Column, Name, Reference as Pointer, Table as Described, TableKind,
};
use sequelizer_engine::arrival::{Arrival, Elsewhere, Held, Listed};
use sequelizer_engine::filter::Family;
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::{Distinct, Engine, Listing, Object, ObjectKind, Schema};

use crate::keys::{POINTS, plain_type, points, points_from};
use crate::line::Row;
use crate::lists::{Part, number, owned, text, together};
use crate::sql::{literal, name};
use crate::{MAIN, MySql, Result};

/// Something that mentions what was looked for.
pub type Mention = (Box<str>, Box<str>, ObjectKind);

/// The tables on the database's own page.
const LISTED: usize = 60;

/// Rows a profile looks at, about, and in how many places of the table.
const PROFILED: u64 = 100_000;
const PLACES: u64 = 50;

/// How long one column's figures may take.
const PROFILING: Duration = Duration::from_secs(10);

/// What the login may do here, whoever gave it: a role's rights are listed
/// nowhere, so one that has a role is taken to have them.
const MAY: &str = "FROM (SELECT GRANTEE, PRIVILEGE_TYPE FROM information_schema.USER_PRIVILEGES \
     UNION ALL SELECT GRANTEE, PRIVILEGE_TYPE FROM information_schema.SCHEMA_PRIVILEGES \
       WHERE DATABASE() LIKE TABLE_SCHEMA) p \
     WHERE (GRANTEE = CONCAT('''', REPLACE(CURRENT_USER(), '@', '''@'''), '''') \
       OR COALESCE(CURRENT_ROLE(), 'NONE') <> 'NONE')";

const TABLES: [&str; 5] = [
    "TABLE_NAME",
    "TABLE_TYPE",
    "TABLE_ROWS",
    "COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0)",
    "TABLE_COMMENT",
];
const FROM_TABLES: &str = "FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE()";

fn object(name: Box<str>, kind: ObjectKind, detail: Option<Box<str>>) -> Object {
    Object {
        schema: 0,
        name,
        kind,
        detail,
        rows: None,
        bytes: None,
        care: None,
        extension: None,
    }
}

/// A row of [`TABLES`] as the explorer lists it.
fn table(row: &Row) -> Object {
    let kind = match text(row, 1) {
        "VIEW" | "SYSTEM VIEW" => ObjectKind::View,
        "SEQUENCE" => ObjectKind::Sequence,
        _ => ObjectKind::Table,
    };
    let is_table = kind == ObjectKind::Table;
    Object {
        rows: number(row, 2).filter(|_| is_table),
        bytes: number(row, 3).filter(|_| is_table),
        ..object(text(row, 0).into(), kind, None)
    }
}

/// `f(a int, b varchar(9))`: parameters are rows of a routine's kind,
/// name, place, mode, name and type.
pub fn signature(routine: &str, kind: &str, parameters: &[Row]) -> String {
    let mut mine: Vec<&Row> = parameters
        .iter()
        .filter(|row| text(row, 0) == kind && text(row, 1) == routine && text(row, 2) != "0")
        .collect();
    mine.sort_by_key(|row| number::<u32>(row, 2));
    let mine: Vec<String> = mine
        .iter()
        .map(|row| {
            let way = match text(row, 3) {
                "IN" | "" => String::new(),
                way => format!("{way} "),
            };
            format!("{way}{} {}", text(row, 4), plain_type(text(row, 5)))
        })
        .collect();
    format!("{routine}({})", mine.join(", "))
}

pub const PARAMETERS: [&str; 6] = [
    "ROUTINE_TYPE",
    "SPECIFIC_NAME",
    "ORDINAL_POSITION",
    "PARAMETER_MODE",
    "PARAMETER_NAME",
    "DTD_IDENTIFIER",
];
pub const FROM_PARAMETERS: &str =
    "FROM information_schema.PARAMETERS WHERE SPECIFIC_SCHEMA = DATABASE()";

/// `every 1 day`, or `once`.
pub const SCHEDULE: &str = "IF(EVENT_TYPE = 'RECURRING', \
     CONCAT('every ', INTERVAL_VALUE, ' ', LOWER(INTERVAL_FIELD)), CONCAT('once, ', EXECUTE_AT))";

impl MySql {
    /// A read that some logins may not make, and some servers don't
    /// answer: then it is as if there were nothing.
    pub(crate) fn if_allowed(&self, sql: &str) -> Result<Vec<Row>> {
        match self.side.rows(sql) {
            Err(error) if !error.lost() => Ok(Vec::new()),
            read => read,
        }
    }

    /// Something that differs once the database's structure does.
    pub fn fingerprint(&self) -> Result<Box<str>> {
        let sum = |words: &str, from: &str| {
            format!(
                "(SELECT CONCAT(COUNT(*), '-', COALESCE(SUM(CRC32(CONCAT_WS('|', {words}))), 0)) \
                 FROM information_schema.{from} = DATABASE())"
            )
        };
        let rows = self.side.rows(&format!(
            "SELECT CONCAT_WS('.', {}, {}, {})",
            sum(
                "TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION, COLUMN_TYPE, IS_NULLABLE, COLUMN_COMMENT",
                "COLUMNS WHERE TABLE_SCHEMA"
            ),
            sum(
                "TABLE_NAME, TABLE_TYPE, TABLE_COMMENT",
                "TABLES WHERE TABLE_SCHEMA"
            ),
            sum(
                "TABLE_NAME, COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME",
                "KEY_COLUMN_USAGE WHERE TABLE_SCHEMA"
            ),
        ))?;
        Ok(rows
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }

    /// Everything the explorer lists.
    pub fn objects(&self) -> Result<Listing> {
        let mut parts = vec![
            Part::new(&TABLES, FROM_TABLES.to_owned()),
            Part::new(
                &["PRIVILEGE_TYPE"],
                format!("{MAY} AND PRIVILEGE_TYPE = 'CREATE'"),
            ),
            Part::new(
                &["ROUTINE_TYPE", "ROUTINE_NAME", "DTD_IDENTIFIER"],
                "FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE()".to_owned(),
            ),
            Part::new(&PARAMETERS, FROM_PARAMETERS.to_owned()),
            Part::new(
                &["TRIGGER_NAME", "EVENT_OBJECT_TABLE", "EVENT_MANIPULATION"],
                "FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE()".to_owned(),
            ),
            Part::new(
                &["INDEX_NAME", "TABLE_NAME", "columns"],
                "FROM (SELECT INDEX_NAME, TABLE_NAME, GROUP_CONCAT(COALESCE(COLUMN_NAME, \
                   '(expression)') ORDER BY SEQ_IN_INDEX SEPARATOR ', ') AS columns \
                 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE() \
                 AND INDEX_NAME <> 'PRIMARY' GROUP BY INDEX_NAME, TABLE_NAME) i"
                    .to_owned(),
            ),
        ];
        parts.push(Part::new(
            &["EVENT_NAME", SCHEDULE],
            "FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE()".to_owned(),
        ));
        let read = together(&self.side, &parts)?;
        let [tables, may, routines, parameters, triggers, indexes, events] = read.as_slice() else {
            return Ok(Listing::default());
        };
        let routines = routines.iter().map(|row| {
            let (kind, called) = (text(row, 0), text(row, 1));
            let gives = owned(row, 2).map(|gives| plain_type(&gives));
            let is_function = kind == "FUNCTION";
            object(
                signature(called, kind, parameters).into(),
                ObjectKind::Function,
                Some(
                    gives
                        .filter(|_| is_function)
                        .unwrap_or_else(|| "procedure".into()),
                ),
            )
        });
        let on = |row: &Row| format!("{} on {}", text(row, 0), text(row, 1)).into();
        let triggers = triggers.iter().map(|row| {
            let fires = text(row, 2).to_lowercase().into();
            object(on(row), ObjectKind::Trigger, Some(fires))
        });
        // Two tables may each have an index of one name.
        let indexes = indexes
            .iter()
            .map(|row| object(on(row), ObjectKind::Index, owned(row, 2)));
        let events = events
            .iter()
            .map(|row| object(text(row, 0).into(), ObjectKind::Event, owned(row, 1)));
        let objects = tables
            .iter()
            .map(table)
            .chain(routines)
            .chain(triggers)
            .chain(indexes)
            .chain(events)
            .collect();
        let schema = Schema {
            name: MAIN.into(),
            owner: "".into(),
            can_create: !may.is_empty(),
            busiest: None,
        };
        Ok(Listing::new(vec![schema], objects))
    }

    /// The columns of a table or a view.
    pub fn columns(&self, _schema: &str, table: &str) -> Result<Vec<Column>> {
        let read = together(
            &self.side,
            &self.columns_parts(&format!("AND TABLE_NAME = {}", literal(table))),
        )?;
        Ok(columns_of(read).remove(table).unwrap_or_default())
    }

    /// The columns of the tables `which` keeps, and which of them are JSON
    /// kept as text.
    fn columns_parts(&self, which: &str) -> Vec<Part<'static>> {
        let columns = Part::new(
            &[
                "TABLE_NAME",
                "COLUMN_NAME",
                "COLUMN_TYPE",
                "COLUMN_COMMENT",
                "ORDINAL_POSITION",
            ],
            format!("FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() {which}"),
        );
        let json = (self.engine == Engine::MariaDb).then(|| {
            Part::new(
                &["TABLE_NAME", "CHECK_CLAUSE"],
                format!(
                    "FROM information_schema.CHECK_CONSTRAINTS \
                     WHERE CONSTRAINT_SCHEMA = DATABASE() \
                     AND CHECK_CLAUSE LIKE 'json_valid(%' {which}"
                ),
            )
        });
        [columns].into_iter().chain(json).collect()
    }

    /// Tables and views with their columns, for completion, search and
    /// the assistant.
    pub fn catalog(&self) -> Result<Catalog> {
        let mut parts = self.columns_parts("");
        let before = parts.len();
        parts.push(Part::new(&TABLES, FROM_TABLES.to_owned()));
        parts.push(Part::new(&POINTS, points_from("")));
        let mut columns = together(&self.side, &parts)?;
        let mut others = columns.split_off(before).into_iter();
        let (tables, keys) = (
            others.next().unwrap_or_default(),
            others.next().unwrap_or_default(),
        );
        let mut columns = columns_of(columns);
        let mut references: BTreeMap<Box<str>, Vec<Pointer>> = BTreeMap::new();
        for points in points(keys) {
            let target = Name::new(&points.schema, &points.to);
            references.entry(points.table).or_default().push(Pointer {
                columns: points.columns.into(),
                target,
                target_columns: points.their_columns.into(),
            });
        }
        let tables = tables
            .iter()
            .map(|row| (table(row), text(row, 4)))
            .filter(|(object, _)| object.kind != ObjectKind::Sequence)
            .map(|(object, comment)| {
                let is_view = object.kind == ObjectKind::View;
                let described = Described::new(
                    Name::new(MAIN, &object.name),
                    columns.remove(&object.name).unwrap_or_default(),
                )
                .with_references(references.remove(&object.name).unwrap_or_default())
                .with_kind(if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                });
                // A view's own comment is that it is one, or why it is broken.
                let described = if comment.is_empty() || is_view {
                    described
                } else {
                    described.with_comment(comment)
                };
                match object.rows {
                    Some(rows) => described.with_rows(rows),
                    None => described,
                }
            })
            .collect();
        Ok(Catalog::new(tables))
    }

    /// The database's own page: its tables, most used first where the
    /// server counts that.
    pub fn arrival(&self) -> Result<Arrival> {
        let read = self
            .side
            .rows(&format!("SELECT {} {FROM_TABLES}", TABLES.join(", ")))?;
        let reads: BTreeMap<Box<str>, u64> = self
            .if_allowed(
                "SELECT OBJECT_NAME, COUNT_READ \
                 FROM performance_schema.table_io_waits_summary_by_table \
                 WHERE OBJECT_TYPE = 'TABLE' AND OBJECT_SCHEMA = DATABASE() AND COUNT_READ > 0",
            )?
            .iter()
            .filter_map(|row| Some((owned(row, 0)?, number(row, 1)?)))
            .collect();
        let mut listed: Vec<Listed> = read
            .iter()
            .map(table)
            .filter(|object| object.kind == ObjectKind::Table)
            .map(|object| Listed {
                schema: MAIN.into(),
                rows: object.rows,
                bytes: object.bytes.unwrap_or_default(),
                reads: reads.get(&object.name).copied().unwrap_or_default(),
                name: object.name,
                // One the login may do nothing with isn't listed at all.
                readable: true,
            })
            .collect();
        let tables = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        let bytes = listed.iter().map(|table| table.bytes).sum();
        listed.sort_by(|a, b| (b.reads, b.bytes, &a.name).cmp(&(a.reads, a.bytes, &b.name)));
        let schemas = if listed.is_empty() {
            Vec::new()
        } else {
            vec![Held {
                name: MAIN.into(),
                tables,
                readable: tables,
                rows: Some(listed.iter().filter_map(|table| table.rows).sum()),
                bytes,
                reads: listed.first().map_or(0, |table| table.reads),
            }]
        };
        let elsewhere = if listed.is_empty() {
            self.elsewhere()?
        } else {
            Vec::new()
        };
        listed.truncate(LISTED);
        Ok(Arrival {
            bytes,
            tables,
            readable: tables,
            listed,
            allow: None,
            elsewhere,
            schemas_in_all: u64::try_from(schemas.len()).unwrap_or(u64::MAX),
            schemas,
        })
    }

    /// The server's other databases, largest first.
    fn elsewhere(&self) -> Result<Vec<Elsewhere>> {
        let rows = self.side.rows(
            "SELECT s.SCHEMA_NAME, COALESCE(SUM(t.DATA_LENGTH + t.INDEX_LENGTH), 0) \
             FROM information_schema.SCHEMATA s \
             LEFT JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = s.SCHEMA_NAME \
             WHERE s.SCHEMA_NAME NOT IN ('mysql', 'information_schema', 'performance_schema', \
               'sys', DATABASE()) \
             GROUP BY s.SCHEMA_NAME ORDER BY 2 DESC, 1 LIMIT 50",
        )?;
        Ok(rows
            .iter()
            .map(|row| Elsewhere {
                name: text(row, 0).into(),
                bytes: number(row, 1).unwrap_or(0),
            })
            .collect())
    }

    /// The views that mention `words`.
    pub fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>> {
        let rows = self.side.rows(&format!(
            "SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_SCHEMA = DATABASE() \
             AND INSTR(LOWER(VIEW_DEFINITION), LOWER({})) > 0 ORDER BY 1 LIMIT 50",
            literal(words)
        ))?;
        Ok(rows
            .iter()
            .map(|row| (MAIN.into(), text(row, 0).into(), ObjectKind::View))
            .collect())
    }

    /// What is kept of columns' values, for telling whether what is known
    /// of them fits here: their types. No row is read.
    pub fn column_stats(&self, asked: &[(Name, Vec<Box<str>>)]) -> Result<BTreeMap<Name, Stats>> {
        if asked.is_empty() {
            return Ok(BTreeMap::new());
        }
        let tables: Vec<String> = asked.iter().map(|(t, _)| literal(&t.table)).collect();
        let which = format!("AND TABLE_NAME IN ({})", tables.join(", "));
        let mut columns = columns_of(together(&self.side, &self.columns_parts(&which))?);
        Ok(asked
            .iter()
            .map(|(table, wanted)| {
                let stats = columns
                    .remove(&table.table)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|column| wanted.contains(&column.name))
                    .map(|column| {
                        let stat = ColumnStat {
                            type_name: column.type_name,
                            ..ColumnStat::default()
                        };
                        (column.name, stat)
                    })
                    .collect();
                // The key outlives what was asked.
                (table.clone(), stats)
            })
            .collect())
    }

    /// The rows a profile looks at: all of a small table, else runs of
    /// rows from all over it where its key is a number, else its first.
    fn sample(&self, table: &str) -> Result<String> {
        let relation = name(table);
        let first = format!("SELECT * FROM {relation} LIMIT {PROFILED}");
        let key = self.side.rows(&format!(
            "SELECT s.COLUMN_NAME FROM information_schema.STATISTICS s \
             JOIN information_schema.COLUMNS c USING (TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME) \
             WHERE s.TABLE_SCHEMA = DATABASE() AND s.TABLE_NAME = {} \
             AND s.INDEX_NAME = 'PRIMARY' AND s.SEQ_IN_INDEX = 1 \
             AND c.DATA_TYPE IN ('int', 'bigint', 'mediumint')",
            literal(table)
        ))?;
        let Some(key) = key.first().map(|row| name(text(row, 0))) else {
            return Ok(first);
        };
        let ends = self
            .side
            .rows(&format!("SELECT MIN({key}), MAX({key}) FROM {relation}"))?;
        let end = |at| ends.first().and_then(|row| number::<i128>(row, at));
        let (Some(low), Some(high)) = (end(0), end(1)) else {
            return Ok(first);
        };
        let (places, run) = (i128::from(PLACES), PROFILED / PLACES);
        let apart = (high - low) / places;
        if apart <= i128::from(run) {
            return Ok(first);
        }
        // Each run is found by the key without reading what is between.
        let runs: Vec<String> = (0..places)
            .map(|n| {
                format!(
                    "(SELECT * FROM {relation} WHERE {key} >= {} ORDER BY {key} LIMIT {run})",
                    low + n * apart
                )
            })
            .collect();
        Ok(runs.join(" UNION ALL "))
    }

    /// What a table's columns hold: worked out from its rows, or from some
    /// of them where there are many.
    pub fn profile(&self, schema: &str, table: &str) -> Result<Profile> {
        let sample = self.sample(table)?;
        let columns = self
            .columns(schema, table)?
            .into_iter()
            .map(|column| {
                let sql = profile_sql(&column, &sample);
                match self.side.rows_within(&sql, Some(PROFILING)) {
                    Ok(rows) => Ok(profiled(column, &rows)),
                    // It took too long, or this login may not read it.
                    Err(error) if !error.lost() => Ok(profiled(column, &[])),
                    Err(error) => Err(error),
                }
            })
            .collect::<Result<_>>()?;
        Ok(Profile { columns })
    }
}

/// The column a check says holds JSON: `` json_valid(`meta`) ``.
pub fn json_column(clause: &str) -> Option<String> {
    let named = clause.strip_prefix("json_valid(`")?.strip_suffix("`)")?;
    Some(named.replace("``", "`"))
}

/// Each table's columns in their order, from what [`MySql::columns_parts`]
/// read.
fn columns_of(read: Vec<Vec<Row>>) -> BTreeMap<Box<str>, Vec<Column>> {
    let mut read = read.into_iter();
    let mut rows = read.next().unwrap_or_default();
    let json: Vec<(Box<str>, String)> = read
        .next()
        .unwrap_or_default()
        .iter()
        .filter_map(|row| Some((owned(row, 0)?, json_column(text(row, 1))?)))
        .collect();
    rows.sort_by_key(|row| number::<u32>(row, 4));
    let mut all: BTreeMap<Box<str>, Vec<Column>> = BTreeMap::new();
    for row in &rows {
        let (table, name) = (text(row, 0), text(row, 1));
        let is_json = json.iter().any(|(t, c)| **t == *table && *c == name);
        let type_name = if is_json {
            "json".into()
        } else {
            plain_type(text(row, 2))
        };
        let column = Column::new(name, &type_name);
        let column = match text(row, 3) {
            "" => column,
            comment => column.with_comment(comment),
        };
        match all.get_mut(table) {
            Some(columns) => columns.push(column),
            None => {
                all.insert(table.into(), vec![column]);
            }
        }
    }
    all
}

/// One column's lines of a profile: what, a value, a figure.
fn profile_sql(column: &Column, sample: &str) -> String {
    let c = name(&column.name);
    let family = Family::of(&column.type_name);
    let bounds = match family {
        Family::Number => Some("v + 0e0"),
        // A time of day has no place on a line of days.
        Family::Time if !column.type_name.starts_with("time(") && &*column.type_name != "time" => {
            Some("TIMESTAMPDIFF(SECOND, '1970-01-01', v)")
        }
        _ => None,
    };
    let more = match (bounds, family) {
        (Some(value), _) => format!(
            ", o AS (SELECT {value} AS b FROM s WHERE v IS NOT NULL), \
             r AS (SELECT b, ROW_NUMBER() OVER (ORDER BY b) - 1 AS n, COUNT(*) OVER () - 1 AS z \
               FROM o WHERE b IS NOT NULL) \
             SELECT 'bound', NULL, b FROM r WHERE n IN (0, z) \
               OR n * 20 DIV z > (n - 1) * 20 DIV z UNION ALL "
        ),
        (None, Family::Text) => " SELECT 'first', LEFT(CONVERT(MIN(v) USING utf8mb4), 200), 0 FROM s \
              UNION ALL SELECT 'last', LEFT(CONVERT(MAX(v) USING utf8mb4), 200), 0 FROM s UNION ALL "
            .to_owned(),
        _ => " ".to_owned(),
    };
    format!(
        "WITH s AS (SELECT {c} AS v FROM ({sample}) t){more}\
         SELECT 'nulls', NULL, AVG(v IS NULL) FROM s \
         UNION ALL SELECT 'distinct', NULL, COUNT(DISTINCT v) FROM s \
         UNION ALL SELECT 'width', NULL, AVG(LENGTH(v)) FROM s \
         UNION ALL SELECT * FROM (SELECT 'common', LEFT(CONVERT(v USING utf8mb4), 200), \
             COUNT(*) / (SELECT COUNT(*) FROM s) AS part FROM s WHERE v IS NOT NULL \
             GROUP BY v HAVING COUNT(*) > 1 ORDER BY part DESC, 2 LIMIT 10) k"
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
