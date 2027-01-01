//! The person's own statements, and their rows read a page at a time.
//!
//! A query's rows stay on the server, behind a scrollable cursor, and the
//! grid asks for the pages it shows: memory on this side is bounded by the
//! pages kept, not by the size of the result. A query and its first page
//! cost one round trip; each further page, one.
//!
//! The cursor lives in a transaction, so while a result is open the
//! connection holds a snapshot and `ACCESS SHARE` locks on what it read.
//! Callers close a result when it is no longer browsed (the app does so
//! after a quiet spell); [`Server::close_rows`] ends the transaction if it
//! was ours. Inside a transaction the person began, the cursor sits in a
//! savepoint, so an error while reading never aborts their transaction.
//!
//! A query that writes, through a function it calls, is run to its end at
//! once, and committed if the transaction is ours: a cursor would have
//! called the function for the first page alone.

use std::fmt::Write as _;
use std::future::poll_fn;
use std::pin::pin;

use futures_core::Stream as _;
use sequelizer_engine::result::{KEPT_ONCE, past_kept};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use tokio_postgres::{SimpleQueryMessage, SimpleQueryStream, Statement};

pub use sequelizer_engine::result::{
    CELL_LIMIT, Cell, Outcome, Page, PageTooLarge, ResultColumn, RowsOpen, kind,
};

use crate::{Error, Result, Server};

const CURSOR: &str = "sequelizer_rows";
/// The cursor a read-only comparison reads through.
const COMPARED: &str = "sequelizer_compared";

/// Whether the session is inside a transaction block: the two times differ
/// there. Sent with the simple protocol, as one message, so outside a block
/// it runs in its own implicit transaction and they are equal. It runs in
/// the person's session before each statement, so every name is the
/// catalog's: a function or operator of the same name earlier in the
/// search path is never called.
pub(crate) const INSIDE: &str = "SELECT pg_catalog.statement_timestamp() \
     OPERATOR(pg_catalog.<>) pg_catalog.transaction_timestamp()";

/// The answer to [`INSIDE`].
pub(crate) fn inside_of(messages: &[SimpleQueryMessage]) -> bool {
    messages.iter().any(|m| match m {
        SimpleQueryMessage::Row(row) => row.get(0) == Some("t"),
        _ => false,
    })
}
const SAVEPOINT: &str = "sequelizer_rows";

/// How many transaction numbers this session holds, its savepoints' among
/// them. One is given at the first write inside each, so a query run in a
/// savepoint of its own wrote if there are more after it than before. The
/// server's locks are looked through only in a transaction that has written:
/// without a number of its own there can be none.
const WRITERS: &str = "SELECT CASE \
     WHEN pg_catalog.pg_current_xact_id_if_assigned() IS NULL THEN 0 \
     ELSE (SELECT pg_catalog.count(*) FROM pg_catalog.pg_locks AS l \
     WHERE l.pid OPERATOR(pg_catalog.=) pg_catalog.pg_backend_pid() \
     AND l.locktype OPERATOR(pg_catalog.=) 'transactionid' \
     AND l.mode OPERATOR(pg_catalog.=) 'ExclusiveLock') END";

/// The answer to [`WRITERS`]; none known of if it wasn't answered.
fn writers_of(
    messages: &std::result::Result<Vec<SimpleQueryMessage>, tokio_postgres::Error>,
) -> u64 {
    let said = messages.iter().flatten().find_map(|m| match m {
        SimpleQueryMessage::Row(row) => row.get(0)?.parse().ok(),
        _ => None,
    });
    said.unwrap_or(0)
}

/// How the open cursor was made, so closing it undoes exactly that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    /// We began the transaction: COMMIT ends it and the cursor.
    OurTransaction,
    /// The person's transaction: release our savepoint, keep theirs.
    TheirTransaction,
}

/// Whether `sql` is a query a cursor can hold. Anything else runs as
/// written.
fn is_query(sql: &str) -> bool {
    matches!(
        first_word(sql).as_str(),
        "SELECT" | "VALUES" | "TABLE" | "WITH"
    )
}

/// How many rows `sql` touched, if it is one that touches rows. The driver
/// says 0 for a statement that counts none (GRANT, VACUUM, SET), which
/// mustn't read as "0 rows".
fn touched(sql: &str, said: Option<u64>) -> Option<u64> {
    said.filter(|rows| {
        *rows > 0
            || matches!(
                first_word(sql).as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "WITH"
            )
    })
}

/// The word `sql` starts with, after comments and parentheses, in
/// capitals; at most its first seven letters.
fn first_word(sql: &str) -> String {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, next)| next);
        } else if rest.starts_with("/*") {
            rest = skip_block_comment(rest);
        } else {
            break;
        }
    }
    rest.chars()
        .take_while(char::is_ascii_alphabetic)
        .take(7)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Past a (nested) block comment at the start of `text`.
fn skip_block_comment(text: &str) -> &str {
    let mut depth = 0_usize;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match (c, chars.peek().map(|&(_, next)| next)) {
            ('/', Some('*')) => {
                depth += 1;
                chars.next();
            }
            ('*', Some('/')) => {
                chars.next();
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return text.get(i + 2..).unwrap_or("");
                }
            }
            _ => {}
        }
    }
    ""
}

/// Whether a value of `ty` is short whatever it holds, so its column is
/// sent as it is: numbers that aren't `numeric`, times, identifiers and
/// the like. Everything else (text, JSON, bytea, arrays, composites,
/// `numeric`, types from extensions) may be long, and is cut on the server.
fn short(ty: &Type) -> bool {
    use tokio_postgres::types::Kind;
    match ty.kind() {
        Kind::Enum(_) => true,
        // `void` and the like have no text worth cutting; a record may hold
        // anything.
        Kind::Pseudo => *ty != Type::RECORD,
        _ => [
            Type::BOOL,
            Type::CHAR,
            Type::NAME,
            Type::INT2,
            Type::INT4,
            Type::INT8,
            Type::FLOAT4,
            Type::FLOAT8,
            Type::OID,
            Type::MONEY,
            Type::DATE,
            Type::TIME,
            Type::TIMETZ,
            Type::TIMESTAMP,
            Type::TIMESTAMPTZ,
            Type::INTERVAL,
            Type::UUID,
            Type::INET,
            Type::CIDR,
            Type::MACADDR,
            Type::MACADDR8,
            Type::PG_LSN,
            Type::XID,
            Type::CID,
            Type::TID,
            Type::REGCLASS,
            Type::REGTYPE,
            Type::REGPROC,
            Type::REGPROCEDURE,
            Type::REGOPER,
            Type::REGOPERATOR,
            Type::REGNAMESPACE,
            Type::REGROLE,
        ]
        .contains(ty),
    }
}

/// What the cursor reads for `sql`, whose result columns are `types`: the
/// query itself when every column is [`short`], else the query with each
/// long column cut on the server to [`CELL_LIMIT`] characters and one more
/// (so a cut is seen), NULL kept NULL. The columns are renamed by
/// position, so duplicate and unnamed ones are told apart; their names and
/// types are the query's own, from describing it. The query sits on lines
/// of its own, so a trailing `--` comment can't swallow what follows.
fn cut_on_server(sql: &str, types: &[&Type]) -> Option<String> {
    if types.iter().all(|ty| short(ty)) {
        return None;
    }
    let limit = CELL_LIMIT + 1;
    // A subquery can't end in `;`, though a statement may.
    let sql = sql.trim_end().trim_end_matches(';');
    let mut select = String::with_capacity(sql.len() + types.len() * 96 + 64);
    select.push_str("SELECT ");
    for (at, ty) in types.iter().enumerate() {
        if at > 0 {
            select.push_str(", ");
        }
        let column = format!("q.c{at}");
        if short(ty) {
            select.push_str(&column);
        } else {
            write!(
                select,
                "CASE WHEN {column} IS NULL THEN NULL ELSE pg_catalog.left(pg_catalog.format('%s', {column}), {limit}) END"
            )
            .ok()?;
        }
    }
    let names: Vec<String> = (0..types.len()).map(|at| format!("c{at}")).collect();
    write!(select, " FROM (\n{sql}\n) AS q({})", names.join(", ")).ok()?;
    Some(select)
}

/// A described statement's result columns, as the grid shows them.
fn result_columns(described: &Statement) -> Box<[ResultColumn]> {
    described
        .columns()
        .iter()
        .map(|c| ResultColumn {
            name: c.name().into(),
            type_name: c.type_().name().into(),
            numeric: numeric(c.type_()),
            from: c.table_oid().zip(c.column_id()),
        })
        .collect()
}

pub(crate) fn numeric(ty: &Type) -> bool {
    [
        Type::INT2,
        Type::INT4,
        Type::INT8,
        Type::FLOAT4,
        Type::FLOAT8,
        Type::NUMERIC,
        Type::OID,
        Type::MONEY,
    ]
    .contains(ty)
}

/// The rows of a simple-query reply, from `start`, and whether fewer came
/// than were asked for (the end).
pub(crate) fn page_of(messages: &[SimpleQueryMessage], start: u64, columns: usize) -> Result<Page> {
    let mut page = Page::new(start, columns);
    for message in messages {
        if let SimpleQueryMessage::Row(row) = message {
            (0..columns).try_for_each(|i| page.push(row.get(i)))?;
        }
    }
    Ok(page.fitted())
}

impl Server {
    /// Runs one statement the person wrote. A query opens a cursor and
    /// reads its first `first_page` rows in the same round trip; anything
    /// else runs as written. Opening a result closes the one before.
    pub async fn run(&mut self, sql: &str, first_page: u32) -> Result<Outcome> {
        self.close_rows().await?;
        self.finished = false;
        self.held = None;
        if !is_query(sql) {
            return self.run_plain(sql).await;
        }
        let (described_first, cut) = self.describe_for_cursor(sql).await;
        let read = cut.as_deref().unwrap_or(sql);
        let declare = format!("DECLARE {CURSOR} SCROLL CURSOR FOR {read}");
        let fetch = format!("FETCH FORWARD {first_page} FROM {CURSOR}");
        let start_transaction = format!("BEGIN; SAVEPOINT {SAVEPOINT}");
        // One round trip, sent in this order: whether the person is inside a
        // transaction (the timestamps differ there), the column types, what
        // has written so far, our transaction and savepoint, the cursor, its
        // first page, what has written since. The cursor goes through the
        // extended protocol, which takes exactly one statement: `SELECT 1;
        // DROP TABLE t` is refused, never half run. BEGIN inside the
        // person's transaction is only a warning.
        let (checked, described, before, begun, declared, first, after) = tokio::join!(
            // Simple protocol: one message, so outside a transaction block
            // the two timestamps are equal. (Under the extended protocol the
            // implicit transaction starts at Parse and they differ.)
            self.client.simple_query(INSIDE),
            async {
                match &described_first {
                    // A statement is a shared handle: this copies a pointer.
                    Some(statement) => Ok(statement.clone()),
                    None => self.client.prepare(sql).await,
                }
            },
            self.client.simple_query(WRITERS),
            self.client.batch_execute(&start_transaction),
            self.client.execute_typed(&declare, &[]),
            self.client.simple_query(&fetch),
            self.client.simple_query(WRITERS),
        );
        let inside = match &checked {
            Ok(messages) => messages.iter().find_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0).map(|v| v == "t"),
                _ => None,
            }),
            Err(_) => None,
        };
        // The check itself is refused in a failed transaction.
        if let Err(error) = &checked
            && error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION)
        {
            self.in_transaction = true;
            self.failed = true;
        }
        let Some(inside) = inside else {
            // The check failed (Stop landed on it) after the rest was sent
            // and ran: undo our transaction or savepoint, going by what the
            // last statement left, so no cursor of ours stays open.
            if begun.is_ok() {
                self.undo(if self.in_transaction {
                    Open::TheirTransaction
                } else {
                    Open::OurTransaction
                })
                .await;
            }
            return Err(checked.err().map_or_else(
                || Error::Unexpected("no row from the transaction check".into()),
                Error::from,
            ));
        };
        self.in_transaction = inside;
        if !inside {
            self.failed = false;
        }
        let open = if inside {
            Open::TheirTransaction
        } else {
            Open::OurTransaction
        };
        if let Err(error) = begun {
            self.undo(open).await;
            return Err(error.into());
        }
        let described = match (described, declared) {
            (Ok(statement), Ok(_)) => statement,
            (described, declared) => {
                self.undo(open).await;
                // A query DECLARE cannot hold (one with a data-modifying
                // WITH) still runs, as written.
                let cannot_hold = declared
                    .as_ref()
                    .err()
                    .and_then(tokio_postgres::Error::code)
                    == Some(&SqlState::FEATURE_NOT_SUPPORTED);
                return match (described, declared) {
                    (Ok(_), Err(_)) if cannot_hold => self.run_plain(sql).await,
                    (Err(error), _) | (_, Err(error)) => Err(error.into()),
                    (Ok(_), Ok(_)) => Err(Error::Unexpected(
                        "a cursor that both opened and failed".into(),
                    )),
                };
            }
        };
        let messages = match first {
            Ok(messages) => messages,
            Err(error) => {
                self.undo(open).await;
                return Err(error.into());
            }
        };
        let wrote = writers_of(&after) > writers_of(&before);
        self.opened(open, (&described, &messages), first_page, wrote)
            .await
    }

    /// The cursor is open and gave its first page, `messages`.
    async fn opened(
        &mut self,
        open: Open,
        (described, messages): (&Statement, &[SimpleQueryMessage]),
        first_page: u32,
        wrote: bool,
    ) -> Result<Outcome> {
        let columns = result_columns(described);
        let first = page_of(messages, 0, columns.len())?;
        let len = (first.rows() < usize::try_from(first_page).unwrap_or(usize::MAX))
            .then(|| u64::try_from(first.rows()).unwrap_or(u64::MAX));
        self.open = Some(open);
        let len = if len.is_none() && wrote {
            let rest = self.finish(open).await?;
            Some(rest.saturating_add(first_page.into()))
        } else {
            len
        };
        Ok(Outcome::Rows(RowsOpen {
            columns,
            first,
            len,
        }))
    }

    /// Runs the open query to its end and closes it, which commits it if the
    /// transaction is ours: how many rows came after those read. A cursor
    /// calls a function only for the rows asked for, so one that writes
    /// would have written for the first page alone.
    async fn finish(&mut self, open: Open) -> Result<u64> {
        let rest = format!("MOVE FORWARD ALL IN {CURSOR}");
        let moved = match self.client.simple_query(&rest).await {
            Ok(messages) => messages,
            Err(error) => {
                self.undo(open).await;
                return Err(error.into());
            }
        };
        self.close_rows().await?;
        self.finished = true;
        let rest = moved.iter().find_map(|message| match message {
            SimpleQueryMessage::CommandComplete(rows) => Some(*rows),
            _ => None,
        });
        Ok(rest.unwrap_or(0))
    }

    /// `sql`'s first `count` rows, read in a read-only transaction with
    /// timeouts and rolled back after: a query set beside the same on
    /// another environment. Only a query is read (it is a cursor's one
    /// statement); a write is refused by the server. For a session of its
    /// own: it begins and ends a transaction.
    pub async fn read_only_rows(
        &self,
        sql: &str,
        count: u32,
    ) -> Result<(Box<[ResultColumn]>, Page)> {
        let (described, cut) = self.describe_for_cursor(sql).await;
        let described = match described {
            Some(statement) => statement,
            // Prepared again for the server's own words on why not.
            None => self.client.prepare(sql).await?,
        };
        let read = cut.as_deref().unwrap_or(sql);
        self.client
            .batch_execute(
                "BEGIN READ ONLY; SET LOCAL statement_timeout = '30s'; \
                 SET LOCAL lock_timeout = '2s'",
            )
            .await?;
        let rows: Result<(Box<[ResultColumn]>, Page)> = async {
            let declare = format!("DECLARE {COMPARED} NO SCROLL CURSOR FOR {read}");
            self.client.execute_typed(&declare, &[]).await?;
            let fetch = format!("FETCH FORWARD {count} FROM {COMPARED}");
            let messages = self.client.simple_query(&fetch).await?;
            let columns = result_columns(&described);
            let page = page_of(&messages, 0, columns.len())?;
            Ok((columns, page))
        }
        .await;
        // Whatever happened, the transaction ends with nothing kept; a
        // session that can't even roll back is closed by its owner.
        self.client.batch_execute("ROLLBACK").await.ok();
        rows
    }

    /// `sql` described, and what the cursor reads for it if long values
    /// are to be cut on the server ([`cut_on_server`]). Described first, at
    /// the cost of one round trip, so a page never brings whole documents.
    /// A statement that can't be described goes on as written, to fail
    /// with the server's own words.
    async fn describe_for_cursor(&self, sql: &str) -> (Option<Statement>, Option<String>) {
        let described = self.client.prepare(sql).await.ok();
        let cut = described.as_ref().and_then(|statement| {
            let types: Vec<&Type> = statement
                .columns()
                .iter()
                .map(tokio_postgres::Column::type_)
                .collect();
            cut_on_server(sql, &types)
        });
        (described, cut)
    }

    /// Rows `start..start + count` of the open result. Fewer come back at
    /// the end. An error closes the result; the connection stays usable.
    pub async fn fetch(&mut self, start: u64, count: u32, columns: usize) -> Result<Page> {
        let Some(open) = self.open else {
            if let Some(held) = self.held {
                return Err(Error::Unexpected(past_kept(held)));
            }
            return Err(Error::Unexpected(if self.finished {
                "the query wrote something, so it was run to its end: \
                 only its first rows are here"
                    .into()
            } else {
                "a fetch with no open result".into()
            }));
        };
        let mut sql = String::with_capacity(96);
        // MOVE ABSOLUTE n leaves the cursor on row n (from 1), so the next
        // FETCH starts at row n + 1: the 0-based `start`.
        write!(
            sql,
            "MOVE ABSOLUTE {start} IN {CURSOR}; FETCH FORWARD {count} FROM {CURSOR}"
        )
        .map_err(|_| Error::Unexpected("formatting a fetch".into()))?;
        match self.client.simple_query(&sql).await {
            Ok(messages) => page_of(&messages, start, columns),
            Err(error) => {
                self.undo(open).await;
                Err(error.into())
            }
        }
    }

    /// The number of rows in the open result. The server runs the query to
    /// its end to know, so the grid asks only when the person wants it.
    pub async fn count_rows(&mut self) -> Result<u64> {
        let Some(open) = self.open else {
            return Err(Error::Unexpected("a count with no open result".into()));
        };
        let sql = format!("MOVE ABSOLUTE 0 IN {CURSOR}; MOVE FORWARD ALL IN {CURSOR}");
        match self.client.simple_query(&sql).await {
            Ok(messages) => Ok(messages
                .iter()
                .filter_map(|m| match m {
                    SimpleQueryMessage::CommandComplete(n) => Some(*n),
                    _ => None,
                })
                .last()
                .unwrap_or(0)),
            Err(error) => {
                self.undo(open).await;
                Err(error.into())
            }
        }
    }

    /// Closes the open result, if any, and ends the transaction if it was
    /// ours. The person's own transaction is left as it was.
    pub async fn close_rows(&mut self) -> Result<()> {
        let sql = match self.open.take() {
            None => return Ok(()),
            Some(Open::OurTransaction) => "COMMIT".to_owned(),
            Some(Open::TheirTransaction) => {
                format!("CLOSE {CURSOR}; RELEASE SAVEPOINT {SAVEPOINT}")
            }
        };
        self.client.batch_execute(&sql).await?;
        Ok(())
    }

    /// Run after a cancel, once the statement it was for has ended. A
    /// cancel that reaches the server between two statements (or while it
    /// reads the next one) is held, and stops whatever runs next: the
    /// person's next statement, which they never asked to stop. This runs
    /// a statement of our own for it to stop instead. Inside the person's
    /// transaction it runs in a savepoint, so their transaction survives.
    pub async fn settle_after_cancel(&mut self) -> Result<()> {
        let sql = if self.in_transaction {
            "SAVEPOINT sequelizer_settle; SELECT 1; RELEASE SAVEPOINT sequelizer_settle"
        } else {
            "SELECT 1"
        };
        match self.client.batch_execute(sql).await {
            Ok(()) => Ok(()),
            Err(error) if error.code() == Some(&SqlState::QUERY_CANCELED) => {
                if self.in_transaction {
                    self.client
                        .batch_execute(
                            "ROLLBACK TO SAVEPOINT sequelizer_settle; \
                             RELEASE SAVEPOINT sequelizer_settle",
                        )
                        .await?;
                }
                Ok(())
            }
            // The person's own transaction had already failed: nothing of
            // ours is left to settle, and their next statement says so.
            Err(error)
                if error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION)
                    && self.in_transaction =>
            {
                Ok(())
            }
            // Failed, outside any transaction of theirs: our cursor's, its
            // rollback stopped by the cancel. Closed, so their next
            // statement runs.
            Err(error) if error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => {
                self.open = None;
                self.client.batch_execute("ROLLBACK").await?;
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Whether a result is open on this connection.
    #[must_use]
    pub const fn has_open_rows(&self) -> bool {
        self.open.is_some()
    }

    /// After an error inside our cursor's transaction: back to where the
    /// person was. Best effort: if this fails too, the connection reports
    /// its own state on the next statement.
    async fn undo(&mut self, open: Open) {
        self.open = None;
        let sql = match open {
            Open::OurTransaction => "ROLLBACK".to_owned(),
            Open::TheirTransaction => {
                format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}")
            }
        };
        // The original error is what the person needs to see. A cancel
        // held for the statement after the one it was meant for can stop
        // this rollback instead, leaving our transaction open and failed;
        // it is spent once it has, so the second one goes through.
        let undone = self.client.batch_execute(&sql).await;
        if matches!(&undone, Err(error) if error.code() == Some(&SqlState::QUERY_CANCELED)) {
            self.client.batch_execute(&sql).await.ok();
        }
    }

    /// A statement that is not a query: run as written. Rows it returns
    /// (EXPLAIN, SHOW, RETURNING) are read into one page as they come, up
    /// to [`KEPT_ONCE`]; the rest is only counted, so the statement ends.
    async fn run_plain(&mut self, sql: &str) -> Result<Outcome> {
        let had_failed = self.in_transaction && self.failed;
        // Sent after the statement, as its own message: whether the
        // session is now inside a transaction block (BEGIN, COMMIT and
        // their kind change it). It fails only in an aborted one.
        let giving = self.client.simple_query_raw(sql).await?;
        let (given, probe) = tokio::join!(
            Given::read(giving, KEPT_ONCE),
            self.client.simple_query(INSIDE)
        );
        match probe {
            Ok(messages) => {
                self.in_transaction = inside_of(&messages);
                self.failed = false;
            }
            Err(error) => {
                // Refused only in a transaction; failed, if that is why.
                self.in_transaction = true;
                self.failed |= error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION);
            }
        }
        let given = given?;
        // The server takes COMMIT of a failed one without a word.
        if had_failed
            && !self.in_transaction
            && matches!(first_word(sql).as_str(), "COMMIT" | "END")
        {
            return Err(Error::RolledBack);
        }
        let Some(columns) = given.columns else {
            return Ok(Outcome::Done {
                rows: touched(sql, given.touched),
            });
        };
        let first = given.page.fitted();
        self.held = (first.row_count() < given.rows).then(|| first.row_count());
        Ok(Outcome::Rows(RowsOpen {
            columns,
            first,
            len: Some(given.rows),
        }))
    }
}

/// What a statement that may run only once gives, as it comes.
#[derive(Default)]
struct Given {
    columns: Option<Box<[ResultColumn]>>,
    /// Its rows, as many as there is room for.
    page: Page,
    /// How many there were.
    rows: u64,
    touched: Option<u64>,
}

impl Given {
    async fn read(giving: SimpleQueryStream, room: usize) -> Result<Self> {
        let mut giving = pin!(giving);
        let mut given = Self::default();
        while let Some(message) = poll_fn(|cx| giving.as_mut().poll_next(cx)).await {
            given.take(&message?, room)?;
        }
        Ok(given)
    }

    fn take(&mut self, message: &SimpleQueryMessage, room: usize) -> Result<()> {
        match message {
            SimpleQueryMessage::RowDescription(described) if self.columns.is_none() => {
                self.page = Page::new(0, described.len());
                let column = |name: &str| ResultColumn {
                    name: name.into(),
                    // The simple protocol does not say; shown as text.
                    type_name: "text".into(),
                    numeric: false,
                    from: None,
                };
                self.columns = Some(described.iter().map(|c| column(c.name())).collect());
            }
            SimpleQueryMessage::Row(row) => {
                self.rows += 1;
                if self.page.weight() <= room {
                    (0..self.page.columns()).try_for_each(|i| self.page.push(row.get(i)))?;
                }
            }
            SimpleQueryMessage::CommandComplete(rows) => {
                self.touched.get_or_insert(*rows);
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{is_query, touched};

    #[test]
    fn only_a_statement_that_touches_rows_says_how_many() {
        for sql in [
            "GRANT SELECT ON t TO app",
            "-- weekly\nVACUUM t",
            "ALTER ROLE app SET x = 1",
        ] {
            assert_eq!(touched(sql, Some(0)), None, "{sql}");
        }
        assert_eq!(touched("update t set a = 1", Some(0)), Some(0));
        assert_eq!(touched("/* old */ DELETE FROM t", Some(3)), Some(3));
        assert_eq!(touched("CREATE TABLE u AS TABLE t", Some(12)), Some(12));
        assert_eq!(touched("INSERT INTO t VALUES (1)", None), None);
    }

    #[test]
    fn long_columns_are_cut_on_the_server_and_short_ones_left_alone() {
        use tokio_postgres::types::Type;
        assert_eq!(super::cut_on_server("SELECT 1", &[&Type::INT4]), None);
        assert_eq!(super::cut_on_server("SELECT", &[]), None, "no columns");
        let cut = super::cut_on_server(
            "SELECT id, body FROM docs -- all of them",
            &[&Type::INT8, &Type::TEXT],
        )
        .unwrap();
        assert_eq!(
            cut,
            "SELECT q.c0, CASE WHEN q.c1 IS NULL THEN NULL ELSE pg_catalog.left(pg_catalog.format('%s', q.c1), 4097) END \
             FROM (\nSELECT id, body FROM docs -- all of them\n) AS q(c0, c1)"
        );
        // JSON, bytea, arrays, numeric and records may be long; void isn't.
        for ty in [
            Type::JSONB,
            Type::BYTEA,
            Type::TEXT_ARRAY,
            Type::NUMERIC,
            Type::RECORD,
        ] {
            assert!(super::cut_on_server("SELECT x", &[&ty]).is_some(), "{ty}");
        }
        assert_eq!(
            super::cut_on_server("SELECT pg_sleep(0)", &[&Type::VOID]),
            None
        );
    }

    #[test]
    fn queries_are_told_from_other_statements() {
        for sql in [
            "select 1",
            "  (SELECT 1)",
            "-- c\nWITH x AS (SELECT 1) TABLE x",
            "/* a /* b */ */ values (1)",
            "table t",
        ] {
            assert!(is_query(sql), "{sql}");
        }
        for sql in [
            "update t set a = 1",
            "explain select 1",
            "show work_mem",
            "/* select */ delete from t",
            "selected",
            "",
        ] {
            assert!(!is_query(sql), "{sql}");
        }
    }
}
