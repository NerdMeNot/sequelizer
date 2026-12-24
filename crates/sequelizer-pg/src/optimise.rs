//! What Optimise reads: how the server would plan the statements that
//! take the most time, and what it has counted about their tables and
//! indexes. Nothing is run: a statement is prepared, planned for any
//! values, and let go of. For a session of Sequelizer's own, never the
//! person's.

use std::collections::BTreeSet;

use sequelizer_engine::health::Statement;
use sequelizer_engine::optimise::{Facts, Finding, Index, NewIndex, Query, Sorted, Table, What};
use tokio_postgres::types::Type;
use tokio_postgres::{Row, SimpleQueryMessage};

use crate::ddl::name;
use crate::explain::scans;
use crate::quote::quote_ident;
use crate::table::unsigned;
use crate::{Error, Result, Server};

mod pipeline;
mod rewrite;
mod trial;

/// The statements planned: past the first few dozen, none takes enough
/// of the day to be worth changing.
const PLANNED: usize = 40;

/// The tables described at most.
const TABLES: i64 = 200;

/// The tables of the statements, and any with an index to drop or rows to
/// clear out. Each: its id, how many rows, how many dead, its size, and
/// the share of dead rows that makes the server vacuum it by itself.
const TABLE_FACTS: &str = "SELECT c.oid, n.nspname::text, c.relname::text,
        GREATEST(s.n_live_tup, c.reltuples)::int8, s.n_dead_tup,
        pg_catalog.pg_table_size(c.oid), c.relpages::int8,
        (SELECT o.option_value::float8 FROM pg_catalog.pg_options_to_table(c.reloptions) o
          WHERE o.option_name = 'autovacuum_vacuum_scale_factor'),
        pg_catalog.current_setting('autovacuum_vacuum_scale_factor')::float8,
        COALESCE((SELECT o.option_value::bool FROM pg_catalog.pg_options_to_table(c.reloptions) o
          WHERE o.option_name = 'autovacuum_enabled'), true),
        (SELECT pg_catalog.date_part('epoch', pg_catalog.now()
                - COALESCE(d.stats_reset, pg_catalog.pg_postmaster_start_time()))::float8
           FROM pg_catalog.pg_stat_database d
          WHERE d.datname = pg_catalog.current_database())
     FROM pg_catalog.pg_stat_user_tables s
     JOIN pg_catalog.pg_class c ON c.oid = s.relid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE c.relkind IN ('r', 'm')
       AND (EXISTS (SELECT 1 FROM ROWS FROM (pg_catalog.unnest($1::text[]),
                                         pg_catalog.unnest($2::text[])) AS a(s, t)
                     WHERE a.s = n.nspname AND a.t = c.relname)
            OR s.n_dead_tup >= 10000
            OR EXISTS (SELECT 1 FROM pg_catalog.pg_stat_user_indexes i
                         JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
                        WHERE i.relid = s.relid AND i.idx_scan = 0 AND ic.relpages >= 128))
     ORDER BY pg_catalog.pg_table_size(c.oid) DESC, c.oid
     LIMIT $3";

/// Every index of those tables. Its key columns are those before the
/// first expression, and only of a kind that finds and sorts them; one
/// that a key, a rule or a partitioned index stands on says so.
const INDEX_FACTS: &str = "SELECT i.indrelid, ic.relname::text,
        CASE WHEN am.amname = 'btree' THEN ARRAY(
            SELECT a.attname::text
              FROM pg_catalog.unnest(i.indkey::int2[]) WITH ORDINALITY k(attnum, at)
              JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
             WHERE k.at <= i.indnkeyatts
               -- Counted from 0, so the first expression's place is the
               -- count of columns before it.
               AND k.at <= COALESCE(
                   pg_catalog.array_position(i.indkey::int2[], 0::int2), 2147483647)
             ORDER BY k.at) ELSE ARRAY[]::text[] END,
        i.indisvalid AND i.indisready AND i.indpred IS NULL,
        pg_catalog.pg_relation_size(i.indexrelid),
        COALESCE(s.idx_scan, 0),
        i.indisunique OR i.indisexclusion OR i.indisreplident
          OR EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conindid = i.indexrelid)
          OR EXISTS (SELECT 1 FROM pg_catalog.pg_inherits h WHERE h.inhrelid = i.indexrelid),
        pg_catalog.pg_get_indexdef(i.indexrelid)
     FROM pg_catalog.pg_index i
     JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
     JOIN pg_catalog.pg_am am ON am.oid = ic.relam
     LEFT JOIN pg_catalog.pg_stat_user_indexes s ON s.indexrelid = i.indexrelid
     WHERE i.indrelid = ANY ($1)
     ORDER BY i.indrelid, ic.relname";

/// Every column's average width, and whether it is a varchar.
const COLUMN_FACTS: &str = "SELECT a.attrelid, a.attname::text,
        COALESCE(st.avg_width, NULLIF(a.attlen, -1)::int4, 16),
        a.atttypid = 'pg_catalog.varchar'::pg_catalog.regtype
     FROM pg_catalog.pg_attribute a
     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     LEFT JOIN pg_catalog.pg_stats st ON st.schemaname = n.nspname
          AND st.tablename = c.relname AND st.attname = a.attname AND NOT st.inherited
     WHERE a.attrelid = ANY ($1) AND a.attnum > 0 AND NOT a.attisdropped";

const PREPARED: &str = "SELECT p.name, pg_catalog.cardinality(p.parameter_types)
     FROM pg_catalog.pg_prepared_statements p WHERE p.name LIKE 'sequelizer\\_optimise\\_%'";

/// Why a change can't be tried.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CantTry {
    /// The query is given something no column says the values of: these
    /// parameters.
    #[error("only you know what {} stands for in it", named(.0))]
    NoValues(Box<[u32]>),
    #[error("the query changes rows, so it isn\u{2019}t run to be timed")]
    Writes,
    #[error("the query calls {0}, which acts on the server")]
    Acts(Box<str>),
    /// Rows changed since the oldest transaction still open keep the
    /// server from using a new index in the transaction that made it.
    #[error(
        "{0} has rows that changed a moment ago, and the server won\u{2019}t use a new index \
         for them yet: vacuum it there, then try again"
    )]
    TooFresh(Box<str>),
}

/// Whether `sql` begins as something with a plan does, after its comments.
fn can_plan(sql: &str) -> bool {
    let mut sql = sql.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    loop {
        let after = if let Some(comment) = sql.strip_prefix("--") {
            comment.split_once('\n')
        } else if let Some(comment) = sql.strip_prefix("/*") {
            comment.split_once("*/")
        } else {
            break;
        };
        let Some((_, rest)) = after else {
            return false;
        };
        sql = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    }
    let end = sql.find(|c: char| !c.is_ascii_alphabetic());
    let word = sql.get(..end.unwrap_or(sql.len())).unwrap_or("");
    [
        "select", "with", "insert", "update", "delete", "merge", "values", "table",
    ]
    .iter()
    .any(|verb| word.eq_ignore_ascii_case(verb))
}

/// `$1 and $3`.
fn named(parameters: &[u32]) -> String {
    let named: Vec<String> = parameters.iter().map(|n| format!("${n}")).collect();
    named.join(" and ")
}

/// A statement to plan, prepared under a name of its own.
struct Asked<'a> {
    statement: &'a Statement,
    name: String,
}

/// The name an index is made with: `orders_customer_id_placed_at_idx`, cut
/// to what the server keeps.
#[must_use]
pub fn index_name(table: &str, columns: &[Sorted]) -> String {
    /// A name is kept to 63 bytes.
    const LONGEST: usize = 63 - "_idx".len();
    let mut full = table.to_owned();
    for column in columns {
        full.push('_');
        full.push_str(&column.column);
    }
    let mut end = full.len().min(LONGEST);
    while !full.is_char_boundary(end) {
        end -= 1;
    }
    full.truncate(end);
    full + "_idx"
}

fn index_on(schema: &str, table: &str, columns: &[Sorted]) -> String {
    let columns: Vec<String> = columns
        .iter()
        .map(|c| {
            let order = if c.descending { " DESC" } else { "" };
            format!("{}{order}", name(&c.column))
        })
        .collect();
    format!("{}.{} ({})", name(schema), name(table), columns.join(", "))
}

/// What a person runs to make `index`: beside everyone's work, so it
/// can't be inside a transaction.
#[must_use]
pub fn create_index_sql(schema: &str, table: &str, index: &NewIndex) -> String {
    format!(
        "CREATE INDEX CONCURRENTLY {}\nON {};",
        name(&index_name(table, &index.columns)),
        index_on(schema, table, &index.columns)
    )
}

/// What makes `finding` so, for the person to run; none where a query is
/// to be written another way.
#[must_use]
pub fn change_sql(finding: &Finding) -> Option<String> {
    let (schema, table) = (&*finding.schema, &*finding.table);
    match &finding.what {
        What::Index(index) => Some(create_index_sql(schema, table, index)),
        What::Hidden { .. } => None,
        What::Drop { indexes, .. } => Some(
            indexes
                .iter()
                .map(|index| {
                    format!(
                        "DROP INDEX CONCURRENTLY {}.{};",
                        name(schema),
                        name(&index.name)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        What::Vacuum { .. } => Some(format!(
            "VACUUM (ANALYZE) {}.{};",
            name(schema),
            name(table)
        )),
    }
}

/// What puts a dropped index back.
#[must_use]
pub fn make_again_sql(index: &Index) -> String {
    let made = index
        .definition
        .replacen("CREATE INDEX ", "CREATE INDEX CONCURRENTLY ", 1);
    format!("{made};")
}

/// What undoes `finding`'s change, for the person to run.
#[must_use]
pub fn undo_sql(finding: &Finding) -> Option<String> {
    match &finding.what {
        What::Index(index) => Some(format!(
            "DROP INDEX CONCURRENTLY {}.{};",
            name(&finding.schema),
            name(&index_name(&finding.table, &index.columns))
        )),
        What::Drop { indexes, .. } => {
            let again: Vec<String> = indexes.iter().map(make_again_sql).collect();
            Some(again.join("\n"))
        }
        What::Hidden { .. } | What::Vacuum { .. } => None,
    }
}

impl Server {
    /// The facts Optimise works from: `statements`, most time first, as
    /// counted over `span` seconds in which every statement took
    /// `busy_ms`. One that can't be planned (its text cut short, a table
    /// of another login's) keeps its times and has no scans.
    pub async fn optimise(
        &self,
        statements: &[Statement],
        span: f64,
        busy_ms: f64,
    ) -> Result<Facts> {
        let plans = self.generic_plans(statements).await?;
        let mut queries = Vec::with_capacity(statements.len());
        let mut wanted: BTreeSet<(Box<str>, Box<str>)> = BTreeSet::new();
        for plan in plans.iter().flatten() {
            let Ok(read) = scans::read(plan, |_, _, _| false) else {
                continue;
            };
            wanted.extend(read.scans.into_iter().map(|scan| (scan.schema, scan.table)));
        }
        let (tables, varchars, counted) = self.table_facts(&wanted).await?;
        for (at, statement) in statements.iter().enumerate() {
            let read = plans.get(at).and_then(Option::as_deref).and_then(|plan| {
                scans::read(plan, |schema, table, column| {
                    varchars
                        .iter()
                        .any(|(s, t, c)| (&**s, &**t, &**c) == (schema, table, column))
                })
                .ok()
            });
            let (cost, scans) = read.map_or((0., Vec::new()), |read| (read.cost, read.scans));
            // Sequelizer's own looks at the catalog, and anyone's, aren't
            // the database's work.
            if !scans.is_empty() && scans.iter().all(|scan| ours_to_skip(&scan.schema)) {
                continue;
            }
            queries.push(Query {
                given: Vec::new(),
                id: statement.id,
                login: statement.login.clone(), // the facts outlive the reading
                sql: statement.query.clone(),
                calls: statement.calls,
                total_ms: statement.total_ms,
                cost,
                scans,
            });
        }
        Ok(Facts {
            span,
            busy_ms,
            queries,
            tables,
            counted,
        })
    }

    /// The first statements' plans for any values, as JSON; `None` where
    /// the server can't make one.
    async fn generic_plans(&self, statements: &[Statement]) -> Result<Vec<Option<String>>> {
        self.client
            .batch_execute("SET plan_cache_mode = force_generic_plan")
            .await?;
        let asked: Vec<Asked<'_>> = statements
            .iter()
            .take(PLANNED)
            .enumerate()
            .map(|(at, statement)| Asked {
                statement,
                name: format!("sequelizer_optimise_{at}"),
            })
            .collect();
        // One statement a message (the extended protocol takes no more),
        // and PREPARE takes nothing but a query or a change to rows: asked
        // for anything else, the server would write an error in its log.
        pipeline::all(asked.iter().map(|asked| {
            let sql = asked.statement.query.trim().trim_end_matches(';');
            let prepare = format!("PREPARE {} AS {sql}", asked.name);
            async move { can_plan(sql) && self.client.execute_typed(&prepare, &[]).await.is_ok() }
        }))
        .await;
        let prepared = self.client.query_typed(PREPARED, &[]).await?;
        let prepared: Vec<(String, i32)> = prepared
            .iter()
            .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
            .collect::<Result<_>>()?;
        let plans = pipeline::all(asked.iter().map(|asked| {
            let count = prepared
                .iter()
                .find(|(name, _)| *name == asked.name)
                .map(|(_, count)| *count);
            async move { self.planned(&asked.name, count?).await }
        }))
        .await;
        let end = prepared
            .iter()
            .map(|(name, _)| format!("DEALLOCATE {name};"))
            .chain(["RESET plan_cache_mode".to_owned()])
            .collect::<String>();
        self.client.batch_execute(&end).await?;
        Ok(plans)
    }

    /// The plan of a prepared statement with `count` parameters.
    async fn planned(&self, prepared: &str, count: i32) -> Option<String> {
        let nothing = (0..count).map(|_| "NULL").collect::<Vec<_>>().join(", ");
        let given = if count > 0 {
            format!("({nothing})")
        } else {
            nothing
        };
        let sql = format!("EXPLAIN (VERBOSE, FORMAT JSON) EXECUTE {prepared}{given}");
        // One that can't be planned has no plan to show, and no more.
        self.document(&sql).await.ok()
    }

    /// The one value an EXPLAIN answers with.
    async fn document(&self, explain: &str) -> Result<String> {
        let messages = self.client.simple_query(explain).await?;
        messages
            .iter()
            .find_map(|message| match message {
                SimpleQueryMessage::Row(row) => row.get(0).map(str::to_owned),
                _ => None,
            })
            .ok_or_else(|| Error::Unexpected("an EXPLAIN without a plan".into()))
    }

    /// The tables, which of their columns are varchars, and how long the
    /// server has counted reads.
    async fn table_facts(
        &self,
        wanted: &BTreeSet<(Box<str>, Box<str>)>,
    ) -> Result<(Vec<Table>, Vec<(Box<str>, Box<str>, Box<str>)>, Option<f64>)> {
        let schemas: Vec<&str> = wanted.iter().map(|(schema, _)| &**schema).collect();
        let names: Vec<&str> = wanted.iter().map(|(_, table)| &**table).collect();
        let rows = self
            .client
            .query_typed(
                TABLE_FACTS,
                &[
                    (&schemas, Type::TEXT_ARRAY),
                    (&names, Type::TEXT_ARRAY),
                    (&TABLES, Type::INT8),
                ],
            )
            .await?;
        let ids: Vec<u32> = rows
            .iter()
            .map(|row| Ok(row.try_get(0)?))
            .collect::<Result<_>>()?;
        let counted = rows
            .first()
            .map(|row| row.try_get::<_, Option<f64>>(10))
            .transpose()?
            .flatten();
        let mut tables = rows.iter().map(table).collect::<Result<Vec<_>>>()?;
        let by = [(
            &ids as &(dyn tokio_postgres::types::ToSql + Sync),
            Type::OID_ARRAY,
        )];
        let (indexes, columns) = tokio::try_join!(
            self.client.query_typed(INDEX_FACTS, &by),
            self.client.query_typed(COLUMN_FACTS, &by),
        )?;
        let place = |row: &Row| -> Result<Option<usize>> {
            let id: u32 = row.try_get(0)?;
            Ok(ids.iter().position(|known| *known == id))
        };
        for row in &indexes {
            if let Some(table) = place(row)?.and_then(|at| tables.get_mut(at)) {
                table.indexes.push(index(row)?);
            }
        }
        let mut varchars = Vec::new();
        for row in &columns {
            let Some(table) = place(row)?.and_then(|at| tables.get_mut(at)) else {
                continue;
            };
            let column: Box<str> = row.try_get::<_, &str>(1)?.into();
            if row.try_get(3)? {
                // Named for the plans, read again with it.
                varchars.push((table.schema.clone(), table.name.clone(), column.clone()));
            }
            let width = u32::try_from(row.try_get::<_, i32>(2)?).unwrap_or(16);
            table.widths.push((column, width));
        }
        Ok((tables, varchars, counted))
    }
}

/// The server's own schemas.
fn ours_to_skip(schema: &str) -> bool {
    schema.starts_with("pg_") || schema == "information_schema"
}

fn table(row: &Row) -> Result<Table> {
    let own: Option<f64> = row.try_get(7)?;
    let set: f64 = row.try_get(8)?;
    let by_itself: bool = row.try_get(9)?;
    Ok(Table {
        schema: row.try_get::<_, &str>(1)?.into(),
        name: row.try_get::<_, &str>(2)?.into(),
        rows: unsigned(row.try_get(3)?).unwrap_or(0),
        dead: unsigned(row.try_get(4)?).unwrap_or(0),
        bytes: unsigned(row.try_get(5)?).unwrap_or(0),
        pages: unsigned(row.try_get(6)?).unwrap_or(0),
        vacuums_at: by_itself.then(|| own.unwrap_or(set)),
        indexes: Vec::new(),
        widths: Vec::new(),
    })
}

fn index(row: &Row) -> Result<Index> {
    Ok(Index {
        name: row.try_get::<_, &str>(1)?.into(),
        columns: row
            .try_get::<_, Vec<&str>>(2)?
            .into_iter()
            .map(Into::into)
            .collect(),
        whole: row.try_get(3)?,
        bytes: unsigned(row.try_get(4)?).unwrap_or(0),
        reads: unsigned(row.try_get(5)?).unwrap_or(0),
        rule: row.try_get(6)?,
        definition: row.try_get::<_, &str>(7)?.into(),
    })
}

/// `schema.table`, quoted.
fn on(schema: &str, table: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_has_a_plan_is_prepared() {
        for sql in [
            "SELECT 1",
            "/* app */ -- why\n (select 1) UNION SELECT 2",
            "With a AS (SELECT 1) TABLE a",
            "UPDATE t SET a = $1",
        ] {
            assert!(can_plan(sql), "{sql}");
        }
        for sql in [
            "COMMIT",
            "DO $$ BEGIN END $$",
            "FETCH 1 FROM c",
            "-- all",
            "/* cut",
            "",
        ] {
            assert!(!can_plan(sql), "{sql}");
        }
    }

    fn by(column: &str, descending: bool) -> Sorted {
        Sorted {
            column: column.into(),
            descending,
        }
    }

    fn finding(what: What) -> Finding {
        Finding {
            schema: "sales".into(),
            table: "orders".into(),
            what,
            saves_ms: 0.,
        }
    }

    #[test]
    fn the_sql_is_made_beside_everyones_work() {
        let index = NewIndex {
            columns: vec![by("customer_id", false), by("Placed", true)],
            equals: 1,
            bytes: 0,
            helped: Vec::new(),
        };
        assert_eq!(
            change_sql(&finding(What::Index(index))).unwrap(),
            "CREATE INDEX CONCURRENTLY \"orders_customer_id_Placed_idx\"\n\
             ON sales.orders (customer_id, \"Placed\" DESC);"
        );
        let old = Index {
            name: "a".into(),
            definition: "CREATE INDEX a ON sales.orders USING btree (box)".into(),
            ..Index::default()
        };
        assert_eq!(
            make_again_sql(&old),
            "CREATE INDEX CONCURRENTLY a ON sales.orders USING btree (box);"
        );
        let drop = What::Drop {
            indexes: vec![old],
            days: 94.,
        };
        assert_eq!(
            change_sql(&finding(drop)).unwrap(),
            "DROP INDEX CONCURRENTLY sales.a;"
        );
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        let name = index_name(&"é".repeat(40), &[by("x", false)]);
        assert!(name.len() <= 63 && name.ends_with("é_idx"), "{name}");
        assert_eq!(index_name("t", &[by("a", true)]), "t_a_idx");
    }
}
