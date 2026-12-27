//! The AI's read-only session.
//!
//! [`Server::ai_session`] hands out an [`AiSession`] only when the
//! connection's [`AiAccess`] lets the AI run reads. Its one method,
//! [`AiSession::read`], has several locks, each enforced by PostgreSQL
//! rather than by reading the SQL:
//!
//! 1. A `READ ONLY` transaction, always rolled back: the server refuses
//!    INSERT, UPDATE, DELETE, DDL, `nextval`, and changing settings for
//!    later statements.
//! 2. The SQL becomes a cursor (`DECLARE … CURSOR FOR`), which PostgreSQL
//!    accepts only for a query, and the extended protocol accepts only one
//!    statement: no `; DROP TABLE` can ride along.
//! 3. `statement_timeout`, `lock_timeout` and a row limit: at most
//!    [`Limits::rows`] rows are fetched, so a huge result never crosses the
//!    network.
//! 4. Some functions act on the server even in a read-only transaction
//!    (ending sessions, reloading settings, advisory locks, reading files,
//!    `dblink`). The query's plan, as the server resolved it, is checked
//!    for calls to them before anything runs. A function defined in the
//!    database, or by an extension not known to be harmless, is refused
//!    too, whatever its body does: its body is not in the plan, and the AI runs as the
//!    connection's own login, which may be able to do anything.
//!
//! 5. Personal columns (those commented `[pii]`, and those marked in
//!    Sequelizer: [`AiSession::withholding`]) are left out or redacted
//!    when the connection's [`Personal`] setting says so. Which result
//!    column came from which table column is the server's answer; a query
//!    that works a personal column into anything else (an expression, a
//!    whole row), or filters, joins, groups or sorts on one, is refused,
//!    as is calling a function defined in the database or reading the
//!    planner's statistics. See [`crate::personal`].
//!
//! Writes never go through here. A write the AI drafts runs in the person's
//! own session after they approve it.

use std::time::Duration;

pub use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{AiAccess, AiScope, AiVerdict, Marked, Personal, StatementKind};
use tokio_postgres::types::{FromSql, Type};
use tokio_postgres::{SimpleQueryMessage, Transaction};

use crate::personal::{self, Withheld};
use crate::{Result, Server};

/// Why the AI was not allowed to run something.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error(
        "this connection's AI access does not let the AI run queries; it can suggest SQL for you to run"
    )]
    AccessTooLow,
    #[error("the query calls {0}(), which acts on the server; the AI never runs it")]
    ServerAction(Box<str>),
    #[error(
        "the query calls {0}(), a function of this database or of an extension; what it does isn't in the plan, so the AI doesn't run it: run it yourself if you mean to"
    )]
    DefinedFunction(Box<str>),
    #[error(
        "the query reads {0}, which this connection's AI may not read; what it may read is set in Settings › General"
    )]
    OutOfScope(Box<str>),
    #[error(
        "the query works {0} into its result, and this connection never sends personal columns; select it plainly, or leave it out"
    )]
    Personal(Box<str>),
    #[error(
        "the query filters, joins, groups or sorts on {0}, which reveals its values a question at a time, and this connection never sends personal columns"
    )]
    Condition(Box<str>),
    #[error(
        "the query calls {0}(), a function defined in this database whose body could read personal columns, and this connection never sends them"
    )]
    Function(Box<str>),
    #[error(
        "the query reads planner statistics, whose common values can be personal, and this connection never sends personal columns"
    )]
    Statistics,
    #[error(
        "the plan doesn't say which tables a part of the query reads, so personal columns can't be told apart, and this connection never sends them"
    )]
    Untold,
    #[error(
        "this connection's AI access does not let the AI draft writes to run; it can suggest SQL for you to run"
    )]
    WritesNotAllowed,
    #[error(
        "only one INSERT, UPDATE, DELETE or MERGE can be approved to run; anything else the AI drafts is yours to copy and run"
    )]
    NotAWrite,
    #[error(
        "the statement holds more than one write, and an approval is for one: draft them one at a time"
    )]
    SeveralWrites,
    #[error(
        "the write calls {0}(), a function defined in this database whose body could change more than rows; run it yourself if you mean to"
    )]
    WriteFunction(Box<str>),
    #[error("your session has a transaction open: commit or roll it back first")]
    InTransaction,
    #[error(
        "it would now change {now} rows, not the {tried} its trial changed, so nothing was kept; try it again to see what changed"
    )]
    RowsMoved { tried: u64, now: u64 },
}

/// The AI's access to one server: reads only. Borrowing the server
/// mutably means nothing else uses the connection while it reads.
#[derive(Debug)]
pub struct AiSession<'s> {
    server: &'s mut Server,
    limits: Limits,
    scope: AiScope,
    marked: Marked,
}

impl AiSession<'_> {
    /// The same session, reading only what `scope` allows.
    #[must_use]
    pub fn within(self, scope: AiScope) -> Self {
        Self { scope, ..self }
    }

    /// The same session, with `marked` as personal as the columns
    /// commented `[pii]`: treated as each read says personal ones are.
    #[must_use]
    pub fn withholding(self, marked: Marked) -> Self {
        Self { marked, ..self }
    }
}

impl Server {
    /// The AI's session, if `access` lets the AI run reads.
    pub fn ai_session(
        &mut self,
        access: AiAccess,
        limits: Limits,
    ) -> std::result::Result<AiSession<'_>, Refused> {
        match access.verdict(StatementKind::Read) {
            AiVerdict::Run => Ok(AiSession {
                server: self,
                limits,
                scope: AiScope::everything(),
                marked: Marked::default(),
            }),
            AiVerdict::NeedsApproval | AiVerdict::SuggestOnly => Err(Refused::AccessTooLow),
        }
    }
}

/// What a read prepares before it fetches: the plan, checked, and the
/// personal columns to withhold.
struct Prepared {
    plan: Vec<Box<str>>,
    withheld: Withheld,
}

impl AiSession<'_> {
    /// Runs one query and returns its first rows, sending personal
    /// columns as they are. Nothing it does outlives the call: the
    /// transaction is always rolled back.
    pub async fn read(&mut self, sql: &str) -> Result<Rows> {
        self.read_as(sql, Personal::Sent).await
    }

    /// As [`Self::read`], with personal columns treated as `personal`
    /// says: left out, redacted, or sent.
    pub async fn read_as(&mut self, sql: &str, personal: Personal) -> Result<Rows> {
        let sql = sql.trim().trim_end_matches(';');
        let limits = self.limits;
        let tx = self
            .server
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        let prepared = match prepare(&tx, sql, limits, (personal, &self.marked), &self.scope).await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        };
        // One more than the limit, to know whether there was more.
        let fetch = format!(
            "FETCH FORWARD {} FROM sequelizer_ai",
            u64::from(limits.rows) + 1
        );
        let messages = tx.simple_query(&fetch).await?;
        tx.rollback().await?;
        Ok(prepared
            .withheld
            .apply(collect(messages, limits.rows), personal))
    }

    /// The plan the server would use for `sql`, as `EXPLAIN` writes it.
    /// Nothing runs: the query is only planned, inside the same read-only
    /// transaction, and must be one query, as for [`Self::read`].
    pub async fn explain(&mut self, sql: &str) -> Result<Box<[Box<str>]>> {
        let sql = sql.trim().trim_end_matches(';');
        let tx = self
            .server
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        let prepared = prepare(
            &tx,
            sql,
            self.limits,
            (Personal::Sent, &self.marked),
            &self.scope,
        )
        .await;
        tx.rollback().await?;
        Ok(prepared?.plan.into_boxed_slice())
    }

    /// The plan with what each step took: the query runs, to its end,
    /// inside the same read-only transaction, rolled back, after the same
    /// checks as [`Self::read_as`] with `personal` (a query that filters on
    /// a personal column could be timed to learn its values). Its rows
    /// never leave the server: only the plan comes back. Ask the person
    /// first: it does the query's whole work.
    pub async fn explain_analyze(
        &mut self,
        sql: &str,
        personal: Personal,
    ) -> Result<Box<[Box<str>]>> {
        let sql = sql.trim().trim_end_matches(';');
        let tx = self
            .server
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        let timed =
            match prepare(&tx, sql, self.limits, (personal, &self.marked), &self.scope).await {
                Ok(_) => {
                    tx.query_typed(&format!("EXPLAIN (ANALYZE, VERBOSE) {sql}"), &[])
                        .await
                }
                Err(error) => {
                    tx.rollback().await?;
                    return Err(error);
                }
            };
        tx.rollback().await?;
        Ok(timed?
            .iter()
            .filter_map(|line| line.try_get::<_, &str>(0).ok().map(Box::from))
            .collect())
    }
}

/// Sets the limits, plans the query, declares its cursor and checks the
/// plan, in one round trip. Personal columns are read from the catalog,
/// and the query's result columns traced to their tables, only when they
/// are not sent.
async fn prepare(
    tx: &Transaction<'_>,
    sql: &str,
    limits: Limits,
    (personal, marked): (Personal, &Marked),
    scope: &AiScope,
) -> Result<Prepared> {
    let settings = format!(
        "SET LOCAL statement_timeout = {}; SET LOCAL lock_timeout = {}; \
         SET LOCAL idle_in_transaction_session_timeout = {}",
        millis(limits.statement_timeout),
        millis(limits.lock_timeout),
        millis(limits.statement_timeout),
    );
    let explain = format!("EXPLAIN (VERBOSE) {sql}");
    // The same plan with each value told apart, for what is personal.
    let judged = format!("EXPLAIN (VERBOSE, FORMAT JSON) {sql}");
    let declare = format!("DECLARE sequelizer_ai NO SCROLL CURSOR FOR {sql}");
    let guarded = personal != Personal::Sent;
    let marked = personal::Names::of(marked);
    // Sent together, in order. DECLARE plans the query but runs nothing;
    // only FETCH does. All are awaited, then checked in the order they
    // were sent: once one fails the rest only say "transaction is
    // aborted", so the first error is the one that explains what went
    // wrong.
    let (settings, plan, declared, columns, functions, judged) = tokio::join!(
        tx.batch_execute(&settings),
        tx.query_typed(&explain, &[]),
        tx.execute_typed(&declare, &[]),
        async {
            if guarded {
                Some(
                    tx.query_typed(
                        personal::COLUMNS,
                        &[
                            (&marked.schemas, Type::TEXT_ARRAY),
                            (&marked.tables, Type::TEXT_ARRAY),
                            (&marked.columns, Type::TEXT_ARRAY),
                        ],
                    )
                    .await,
                )
            } else {
                None
            }
        },
        tx.query_typed(personal::FUNCTIONS, &[]),
        async {
            if guarded {
                Some(tokio::join!(tx.prepare(sql), tx.query_typed(&judged, &[])))
            } else {
                None
            }
        },
    );
    settings?;
    let plan: Vec<Box<str>> = plan?
        .iter()
        .filter_map(|line| line.try_get::<_, &str>(0).ok().map(Box::from))
        .collect();
    declared?;
    if let Some(function) = plan.iter().find_map(|line| server_action(line)) {
        return Err(Refused::ServerAction(function.into()).into());
    }
    let functions = personal::functions(&functions?);
    if let Some(function) = personal::called(&plan, &functions) {
        return Err(Refused::DefinedFunction(function).into());
    }
    if !scope.is_everything() {
        // Planning locked every table and view the query reaches, views
        // expanded: the server's own list, not one read from the SQL.
        let reached = tx.query_typed(REACHED, &[]).await?;
        // A row that doesn't read can't be checked: it is refused, not passed.
        let outside = reached.iter().find_map(|row| {
            match (row.try_get::<_, &str>(0), row.try_get::<_, &str>(1)) {
                (Ok(schema), Ok(table)) => {
                    (!scope.allows(schema, table)).then(|| format!("{schema}.{table}"))
                }
                _ => Some("a table it couldn't name".to_owned()),
            }
        });
        if let Some(outside) = outside {
            return Err(Refused::OutOfScope(outside.into()).into());
        }
    }
    let withheld = match (columns, judged) {
        (Some(columns), Some((origins, judged))) => {
            let columns = personal::columns(&columns?);
            let origins: Vec<_> = origins?
                .columns()
                .iter()
                .map(|column| column.table_oid().zip(column.column_id()))
                .collect();
            let judged = judged?;
            let document: Option<Json> = judged.first().and_then(|row| row.try_get(0).ok());
            match document.and_then(|Json(document)| personal::told(document)) {
                Some(told) => personal::withhold(&told, &columns, &functions, &origins)?,
                None if columns.is_empty() => Withheld::default(),
                None => return Err(Refused::Untold.into()),
            }
        }
        _ => Withheld::default(),
    };
    Ok(Prepared { plan, withheld })
}

/// A `json` value's text, as the server wrote it.
struct Json<'r>(&'r str);

impl<'r> FromSql<'r> for Json<'r> {
    fn from_sql(
        _: &Type,
        raw: &'r [u8],
    ) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(std::str::from_utf8(raw)?))
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::JSON
    }
}

fn millis(duration: Duration) -> u128 {
    duration.as_millis()
}

fn collect(messages: Vec<SimpleQueryMessage>, limit: u32) -> Rows {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let (columns, rows, total) = messages.into_iter().fold(
        (Box::<[Box<str>]>::default(), Vec::new(), 0_usize),
        |(columns, mut rows, total), message| match message {
            SimpleQueryMessage::RowDescription(described) => {
                let columns = described.iter().map(|c| Box::from(c.name())).collect();
                (columns, rows, total)
            }
            SimpleQueryMessage::Row(row) if total < limit => {
                // The message buffer is dropped after this; the values are kept.
                let values = (0..row.len()).map(|i| row.get(i).map(Box::from)).collect();
                rows.push(values);
                (columns, rows, total + 1)
            }
            SimpleQueryMessage::Row(_) => (columns, rows, total + 1),
            _ => (columns, rows, total),
        },
    );
    Rows {
        columns,
        rows,
        more: total > limit,
        withheld: Box::default(),
    }
}

/// The tables, views and foreign tables this transaction holds a lock on:
/// planning a query locks every one it reaches.
const REACHED: &str = "\
SELECT n.nspname, c.relname \
FROM pg_catalog.pg_locks l \
JOIN pg_catalog.pg_class c ON c.oid = l.relation \
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
WHERE l.locktype = 'relation' AND l.pid = pg_catalog.pg_backend_pid() \
AND c.relkind IN ('r', 'p', 'v', 'm', 'f')";

/// Functions that act on the server, or reach outside it, even inside a
/// read-only transaction.
const SERVER_ACTIONS: &[&str] = &[
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    "pg_switch_wal",
    "pg_create_restore_point",
    "pg_log_backend_memory_contexts",
    "pg_wal_replay_pause",
    "pg_wal_replay_resume",
    "pg_backup_start",
    "pg_backup_stop",
    "pg_start_backup",
    "pg_stop_backup",
    "pg_notify",
    "set_config",
    "lo_import",
    "lo_export",
    "lo_unlink",
    "lo_create",
    "lo_creat",
    "lo_put",
    "lo_from_bytea",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "pg_file_write",
    "pg_file_rename",
    "pg_file_unlink",
    "pg_logical_emit_message",
    "pg_drop_replication_slot",
    "pg_create_physical_replication_slot",
    "pg_create_logical_replication_slot",
    "pg_copy_physical_replication_slot",
    "pg_copy_logical_replication_slot",
    "pg_replication_slot_advance",
    "pg_logical_slot_get_changes",
    "pg_logical_slot_get_binary_changes",
    "pg_import_system_collations",
    "pg_prewarm",
    "pg_stat_statements_reset",
    // These run SQL given as text, which the plan cannot show.
    "query_to_xml",
    "query_to_xml_and_xmlschema",
    "query_to_xmlschema",
    "cursor_to_xml",
    "cursor_to_xmlschema",
    // These read a table, or run a query, named only when they run.
    "ts_stat",
];

/// Families matched by prefix.
const SERVER_ACTION_PREFIXES: &[&str] = &[
    "pg_advisory_",
    "pg_try_advisory_",
    "dblink",
    "pg_replication_origin_",
    "pg_stat_reset",
    "database_to_xml",
    "schema_to_xml",
    "table_to_xml",
];

/// The first call in a plan line to a function that acts on the server.
/// Only names followed by `(` count, so a column called `dblink_url` does
/// not.
pub(crate) fn server_action(line: &str) -> Option<&str> {
    line.match_indices(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .scan(0, |start, (end, separator)| {
            let word = line.get(*start..end);
            *start = end + separator.len();
            Some(word.filter(|_| separator == "("))
        })
        .flatten()
        .find(|word| {
            let word = word.to_ascii_lowercase();
            SERVER_ACTIONS.contains(&word.as_str())
                || SERVER_ACTION_PREFIXES.iter().any(|p| word.starts_with(p))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_that_act_on_the_server_are_found_in_plan_lines() {
        let line = "Output: pg_terminate_backend(pg_stat_activity.pid)";
        assert_eq!(server_action(line), Some("pg_terminate_backend"));
        assert_eq!(
            server_action("Filter: (pg_try_advisory_lock((o.id)::bigint))"),
            Some("pg_try_advisory_lock")
        );
        assert_eq!(
            server_action("Function Call: dblink('x'::text, 'y'::text)"),
            Some("dblink")
        );
        assert_eq!(
            server_action("Output: PG_RELOAD_CONF()"),
            Some("PG_RELOAD_CONF")
        );
    }

    #[test]
    fn names_that_are_not_calls_pass() {
        assert_eq!(server_action("Output: t.dblink_url, t.set_config"), None);
        assert_eq!(server_action("Seq Scan on public.orders o"), None);
        assert_eq!(server_action("Output: count(*), max(o.total)"), None);
    }

    #[test]
    fn rows_past_the_limit_are_counted_not_kept() {
        let rows = collect(Vec::new(), 10);
        assert!(!rows.more);
        assert_eq!(rows.rows.len(), 0);
    }
}
