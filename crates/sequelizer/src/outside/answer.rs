//! What another AI app is answered. Each question reads afresh what the
//! person shares; a database they don't share is answered exactly as one
//! that isn't there. Rows come through the AI's own read-only connection
//! (`ai_reader.rs`), held to the same tables and the same personal columns
//! as Converse, and every statement goes to the audit log with the app's
//! name.

use std::time::Instant;

use gpui::AsyncApp;
use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{AiAccess, Marked, Personal, Sharing, Surface};
use sequelizer_mcp::wire::Request;
use sequelizer_mcp::{Said, tools};
use sequelizer_store::{
    Actor, Audit, ConnectionAi, Error, PasswordFrom, SavedConnection, Scope, Store,
};

use crate::ai_reader::{self, AiReader};
use crate::ai_switch;
use crate::db::Credentials;
use crate::io::Io;
use crate::local::Local;
use crate::shell::Told;
use crate::windows::{self, Place, Then};

/// The most rows one question is answered with.
const ROWS: u32 = 500;
/// The most text of rows in one answer: about 8,000 tokens, well under
/// what Claude Code takes from a tool.
const BYTES: usize = 30_000;
/// The longest SQL put before the person.
const LONGEST_SQL: usize = 100_000;

const NOTHING_SHARED: &str = "The person doesn’t share any database with other AI apps yet. They \
                              choose in Sequelizer: Settings › General › Other AI apps.";

/// A connection the person shares, and how much of it.
struct Shared {
    saved: SavedConnection,
    ai: ConnectionAi,
}

/// The database connections opened for other apps, kept for the next
/// question and closed after a while without one.
#[derive(Default)]
pub(super) struct Readers {
    open: Vec<(SavedConnection, AiReader)>,
    used: u64,
}

impl Readers {
    /// How many questions came so far.
    pub(super) const fn used(&self) -> u64 {
        self.used
    }

    /// Closes them all, if nothing was asked since question `then`.
    pub(super) fn rest(&mut self, then: u64) {
        if self.used == then {
            self.open.clear();
        }
    }

    /// Closes those of connections no longer shared, or edited since.
    fn keep_shared(&mut self, shared: &[Shared]) {
        self.open.retain(|(opened, _)| {
            shared
                .iter()
                .any(|one| one.ai.shared == Sharing::Rows && same_place(&one.saved, opened))
        });
    }

    fn of(&self, id: i64) -> Option<&AiReader> {
        let (_, reader) = self.open.iter().find(|(saved, _)| saved.id == id)?;
        Some(reader)
    }

    fn close(&mut self, id: i64) {
        self.open.retain(|(saved, _)| saved.id != id);
    }
}

/// Whether a connection opened for `b` goes where `a` does, as it does.
fn same_place(a: &SavedConnection, b: &SavedConnection) -> bool {
    a.id == b.id
        && a.engine == b.engine
        && (&a.host, a.port, &a.database, &a.user, a.tls)
            == (&b.host, b.port, &b.database, &b.user, b.tls)
        && (&a.way, &a.lake, &a.file, &a.keys, &a.password)
            == (&b.way, &b.lake, &b.file, &b.keys, &b.password)
}

/// Answers one question.
pub(super) async fn answer(request: &Request, readers: &mut Readers, cx: &AsyncApp) -> Said {
    readers.used += 1;
    let shared = match all_shared(cx).await {
        Ok(shared) => shared,
        Err(why) => return Said::failed(why),
    };
    readers.keep_shared(&shared);
    if *request.tool == *tools::LIST_DATABASES {
        return Said::ok(listed(&shared));
    }
    let one = match pick(shared, request.argument("database")) {
        Ok(one) => one,
        Err(why) => return Said::failed(why),
    };
    let said = match &*request.tool {
        tools::FIND_TABLES => find(one, request.argument("words").unwrap_or_default(), cx).await,
        tools::DESCRIBE_TABLE => match request.argument("table") {
            Some(table) => describe(one, table, cx).await,
            None => Err("Say which `table`".to_owned()),
        },
        tools::RUN_QUERY | tools::EXPLAIN | tools::OPEN_IN_QUERY => match request.argument("sql") {
            Some(sql) => statement(&one, request, sql, readers, cx).await,
            None => Err("Give the SQL as `sql`".to_owned()),
        },
        // A helper newer than the open app, until the app is opened again.
        _ => Err("The open Sequelizer doesn’t have that tool: it needs opening again".to_owned()),
    };
    match said {
        Ok(text) => Said::ok(text),
        Err(why) => Said::failed(why),
    }
}

/// What the person shares now, in the order they keep their connections.
async fn all_shared(cx: &AsyncApp) -> Result<Vec<Shared>, String> {
    let asking = cx.update(|cx| cx.global::<Local>().ask(|store| read_shared(store)));
    let Some(Ok(shared)) = asking.await else {
        return Err("Sequelizer couldn’t read its own file".to_owned());
    };
    // Turned off a moment ago, and not kept yet: off all the same.
    Ok(cx.update(|cx| {
        shared
            .into_iter()
            .filter(|one| !ai_switch::is_off(Some(one.saved.id), cx))
            .collect()
    }))
}

fn read_shared(store: &Store) -> Result<Vec<Shared>, Error> {
    let switches = store.ai_switches()?;
    if !switches.answers_outside() {
        return Ok(Vec::new());
    }
    let mut shared = Vec::new();
    for saved in store.connections()? {
        if !switches.on(Some(saved.id)) {
            continue;
        }
        let ai = store.connection_ai(saved.id, saved.environment.protection)?;
        if ai.shared != Sharing::Nothing {
            shared.push(Shared { saved, ai });
        }
    }
    Ok(shared)
}

fn listed(shared: &[Shared]) -> String {
    if shared.is_empty() {
        return NOTHING_SHARED.to_owned();
    }
    let lines: Vec<String> = shared
        .iter()
        .map(|one| {
            let may = match one.ai.shared {
                Sharing::Rows => "you may run reads",
                Sharing::Tables | Sharing::Nothing => {
                    "its tables only; nothing runs here, so give SQL to open_in_query"
                }
            };
            format!("{} ({}): {may}", one.saved.title(), one.saved.engine)
        })
        .collect();
    lines.join("\n")
}

/// A name as it is compared: models drop the dot, or write a comma.
fn plain(name: &str) -> String {
    name.split(|c: char| c.is_whitespace() || matches!(c, '·' | ','))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The one called `name`: by its whole name, or the database's alone where
/// only one of its environments is shared.
fn pick(shared: Vec<Shared>, name: Option<&str>) -> Result<Shared, String> {
    if shared.is_empty() {
        return Err(NOTHING_SHARED.to_owned());
    }
    let wanted = plain(name.unwrap_or_default());
    let called = |one: &Shared| plain(&one.saved.title()) == wanted;
    let of_group = |one: &Shared| plain(&one.saved.group.name) == wanted;
    let at = shared.iter().position(called).or_else(|| {
        let at = shared.iter().position(of_group)?;
        (shared.iter().filter(|one| of_group(one)).count() == 1).then_some(at)
    });
    let names: Vec<String> = shared.iter().map(|one| one.saved.title()).collect();
    at.and_then(|at| shared.into_iter().nth(at)).ok_or_else(|| {
        format!(
            "Name one of the shared databases as `database`: {}",
            names.join("; ")
        )
    })
}

/// Asks the store's thread what it knows of `one`.
async fn told<T: Send + 'static>(
    one: Shared,
    ask: impl FnOnce(&Store, &SavedConnection, Told) -> Result<T, String> + Send + 'static,
    cx: &AsyncApp,
) -> Result<T, String> {
    let asking = cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            let told = Told::of(store, &one.saved, &one.ai.scope)?;
            ask(store, &one.saved, told)
        })
    });
    asking
        .await
        .unwrap_or_else(|| Err("Sequelizer is closing".to_owned()))
}

async fn find(one: Shared, words: &str, cx: &AsyncApp) -> Result<String, String> {
    let words = words.to_owned(); // the store's thread keeps its own
    told(one, move |_, _, told| Ok(told.find(&words)), cx).await
}

async fn describe(one: Shared, table: &str, cx: &AsyncApp) -> Result<String, String> {
    let table = table.to_owned(); // the store's thread keeps its own
    told(one, move |_, _, told| told.describe(&table), cx).await
}

/// Runs, explains or shows `sql`, and keeps what came of it.
async fn statement(
    one: &Shared,
    request: &Request,
    sql: &str,
    readers: &mut Readers,
    cx: &AsyncApp,
) -> Result<String, String> {
    let dialect = one.saved.engine.dialect();
    let sql = &*sequelizer_sql::without_home(dialect, sql);
    let (said, outcome) = if *request.tool == *tools::OPEN_IN_QUERY {
        open(one, sql, cx)
    } else if one.ai.shared < Sharing::Rows {
        let why = format!(
            "The person shares only the tables of {}, so nothing was run. Use open_in_query to \
             put the SQL in front of them, or ask them to share its rows in Sequelizer: \
             Settings › General › Other AI apps.",
            one.saved.title()
        );
        (Err(why), "not run, only its tables are shared".to_owned())
    } else if sequelizer_sql::changes_rows(dialect, sql)
        || sequelizer_sql::changes_structure(dialect, sql)
    {
        // Only said better here: the read-only session is what refuses it.
        let why = "That would change the database, and only reads run here. Give it to \
                   open_in_query, for the person to read and run."
            .to_owned();
        (Err(why), "not run, it would change something".to_owned())
    } else {
        read(one, &request.tool, sql, readers, cx).await
    };
    let plan = *request.tool == *tools::EXPLAIN;
    keep(one, &request.app, plan, sql, outcome, cx).await;
    said
}

/// Puts `sql` in a new tab of its connection, not run: the window that
/// holds it, else one of its own, so nobody's work is taken away.
fn open(one: &Shared, sql: &str, cx: &AsyncApp) -> (Result<String, String>, String) {
    if sql.len() > LONGEST_SQL {
        let why = "That is too long to open: 100,000 characters at most".to_owned();
        return (Err(why), "not opened, too long".to_owned());
    }
    let (id, sql) = (one.saved.id, sql.into());
    cx.update(|cx| windows::open_saved(id, Then::Write { sql, from: None }, Place::New, cx));
    let said = format!(
        "It is open in Sequelizer on {}, not run. The person reads it and runs it themselves; you \
         aren’t told what came of it, so ask them.",
        one.saved.title()
    );
    (Ok(said), "not run, opened in Query for you".to_owned())
}

/// A read or a plan, through the connection's own reader.
async fn read(
    one: &Shared,
    tool: &str,
    sql: &str,
    readers: &mut Readers,
    cx: &AsyncApp,
) -> (Result<String, String>, String) {
    let id = one.saved.id;
    let ready = match ready(one, readers, cx).await {
        Ok(ready) => ready,
        Err(why) => {
            let outcome = format!("not run: {why}");
            return (Err(why), outcome);
        }
    };
    let Some(reader) = readers.of(id) else {
        let gone = ai_reader::gone().to_string();
        return (Err(gone), "not run".to_owned());
    };
    let access = (AiAccess::Read, &one.ai.scope);
    let started = Instant::now();
    let result = if tool == tools::EXPLAIN {
        let plan = reader.plan(sql, access, None).await;
        plan.map(|lines| (lines.join("\n"), "sent its plan".to_owned()))
    } else {
        let limits = Limits::default().with_rows(ROWS);
        reader
            .read(sql, access, limits, ready)
            .await
            .map(|rows| sent(&rows))
    };
    let ms = started.elapsed().as_millis();
    match result {
        Ok((text, sent)) => (Ok(text), format!("{sent} · {ms} ms")),
        Err(error) => {
            if error.lost() {
                readers.close(id);
            }
            let why = error.to_string();
            let outcome = format!("not sent: {why}");
            (Err(why), outcome)
        }
    }
}

/// The rows as the other app reads them, and what was sent, for the person.
fn sent(rows: &Rows) -> (String, String) {
    let (text, shown) = sequelizer_context::result_within(
        BYTES,
        &rows.columns,
        &rows.rows,
        rows.more,
        &rows.withheld,
    );
    let held = if rows.withheld.is_empty() {
        String::new()
    } else {
        format!(", {} held back", rows.withheld.join(", "))
    };
    let s = if shown == 1 { "" } else { "s" };
    (text, format!("sent {shown} row{s}{held}"))
}

/// The reader of `one`, open, and what it does with personal columns,
/// read just before each use. Where that can't be known nothing is read.
async fn ready(
    one: &Shared,
    readers: &mut Readers,
    cx: &AsyncApp,
) -> Result<(Personal, Marked), String> {
    // The store's own copies.
    let asked = Shared {
        saved: one.saved.clone(),
        ai: one.ai.clone(),
    };
    let marked = told(asked, |store, saved, told| told.marked(store, saved), cx).await?;
    let personal = match one.ai.privacy.personal {
        Personal::Never => Personal::Never,
        // Converse may be sent them; another app never is.
        Personal::Redacted | Personal::Sent => Personal::Redacted,
    };
    if readers.of(one.saved.id).is_none() {
        let reader = connect(&one.saved, cx).await?;
        // Kept to tell whether the connection was edited since.
        readers.open.push((one.saved.clone(), reader));
    }
    Ok((personal, marked))
}

/// Connects as the connection's own login: with what its open window
/// signed in with, else with what is kept.
async fn connect(saved: &SavedConnection, cx: &AsyncApp) -> Result<AiReader, String> {
    let (target, credentials) = cx.update(|cx| {
        let held =
            windows::connection_of(saved.id, cx).filter(|held| *held.database() == *saved.database);
        let credentials = match held {
            Some(held) => Credentials::like(&held.spare()),
            None if saved.password == PasswordFrom::Ask => {
                return Err(format!(
                    "{} asks for its password each time. Ask the person to open it in Sequelizer, \
                     then try again.",
                    saved.title()
                ));
            }
            None => Credentials::of(saved),
        };
        Ok((
            windows::prepared(windows::target_of(saved), cx),
            credentials,
        ))
    })?;
    let target = target.await;
    let opening = cx.update(|cx| AiReader::open(cx.global::<Io>(), target, credentials));
    opening
        .await
        .map_err(|error| format!("couldn’t connect to {}: {error}", saved.title()))
}

/// Writes the statement and what came of it to the audit log, before the
/// other app is answered.
async fn keep(one: &Shared, app: &str, plan: bool, sql: &str, outcome: String, cx: &AsyncApp) {
    // Owned by the store's thread.
    let (connection, database, app): (Box<str>, Box<str>, Box<str>) = (
        one.saved.name.clone(),
        one.saved.database.clone(),
        app.into(),
    );
    let sql = if plan {
        format!("EXPLAIN {sql}")
    } else {
        sql.to_owned()
    };
    let keeping = cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            let entry = Audit {
                scope: Scope {
                    connection: &connection,
                    database: &database,
                },
                actor: Actor::Ai,
                surface: Surface::Work,
                sql: &sql,
                question: None,
                approved_by: None,
                outcome: &outcome,
            };
            store.audit_outside(&entry, &app)
        })
    });
    // A store that can't be written says so itself, in every window.
    keeping.await;
}

#[cfg(test)]
#[path = "answer_tests.rs"]
mod tests;
