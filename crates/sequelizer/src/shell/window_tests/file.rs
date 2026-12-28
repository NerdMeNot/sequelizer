//! A window on a database that is a file: made where there was none, its
//! rows changed by their key, read by the AI's own session.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::TestAppContext;
use sequelizer_engine::edit::{Applied, Edits};
use sequelizer_engine::result::{Cell, Limits};
use sequelizer_engine::rows::key_of;
use sequelizer_engine::{
    AiAccess, AiScope, ColumnDefault, ConnectProblem, Engine, Marked, Personal, TlsMode,
};
use sequelizer_store::{ConnectionSettings, Joining, PasswordFrom, SavedConnection};

use super::super::Shell;
use super::{click, close, until};
use crate::ai_reader::AiReader;
use crate::db::server_tests::wait;
use crate::db::{Connection, Credentials, Password, Target};
use crate::io::Io;
use crate::local::Local;
use crate::windows::{self, Opening};

/// A saved connection to the file, or the address, at `path`.
fn saved_file(local: &Local, engine: Engine, path: &str) -> SavedConnection {
    saved(local, engine, Some(path), ("", 0, "shop", ""))
}

/// A saved connection to a file, or to a server: its host, port, database
/// and login.
pub(super) fn saved(
    local: &Local,
    engine: Engine,
    path: Option<&str>,
    (host, port, database, user): (&'static str, u16, &'static str, &'static str),
) -> SavedConnection {
    // Owned: it goes to the store's thread.
    let path = path.map(ToOwned::to_owned);
    wait(local.ask(move |store| {
        let environment = store.environments().unwrap().first().unwrap().id;
        store
            .save_connection(
                None,
                &ConnectionSettings {
                    name: "shop",
                    engine,
                    host,
                    port,
                    database,
                    user,
                    tls: TlsMode::Off,
                    environment,
                    ai_access: AiAccess::Read,
                    way: None,
                    joining: Joining::New("shop"),
                    replica: false,
                    password: &PasswordFrom::System,
                    lake: None,
                    keys: None,
                    file: path.as_deref(),
                },
            )
            .unwrap();
        store.connections().unwrap().pop().unwrap()
    }))
    .unwrap()
}

fn folder(for_what: &str) -> PathBuf {
    let name = format!("sqz-window-file-{}-{for_what}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// A file asks for no secret.
const fn nothing() -> Credentials {
    Credentials::password(Password::None)
}

const DUCKDB: [&str; 3] = [
    "CREATE TABLE customers (id INTEGER PRIMARY KEY, name VARCHAR)",
    "INSERT INTO customers VALUES (1, 'Ada'), (2, 'Grace')",
    "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), \
     total DECIMAL(10,2), with_tax DECIMAL(10,2) GENERATED ALWAYS AS (total * 1.2))",
];

const SQLITE: [&str; 3] = [
    "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT)",
    "INSERT INTO customers VALUES (1, 'Ada'), (2, 'Grace')",
    "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), \
     total DECIMAL(10,2), with_tax DECIMAL(10,2) GENERATED ALWAYS AS (total * 1.2))",
];

fn a_file_is_worked_in(engine: Engine, tables: &[&str], cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    let folder = folder(engine.key());
    let saved = saved_file(&local, engine, &folder.join("shop.db").to_string_lossy());

    // Opening never makes one; asked to, it does.
    let mut target = windows::target_of(&saved);
    let missing = wait(Connection::open(&io, target.clone(), nothing()));
    assert_eq!(
        missing.unwrap_err().connect_problem(),
        ConnectProblem::NoFile
    );
    if let Some(file) = &mut target.file {
        file.make = true;
    }
    is_worked_in((io, local), (saved, target), nothing, tables, cx);
    std::fs::remove_dir_all(&folder).ok();
}

pub(super) fn is_worked_in(
    (io, local): (Io, Local),
    (saved, target): (SavedConnection, Target),
    signed_in: fn() -> Credentials,
    tables: &[&str],
    cx: &mut TestAppContext,
) {
    let engine = saved.engine;
    // A server has screens a file has no use for.
    let server = engine.is_mysql();
    let made = wait(Connection::open(&io, target.clone(), signed_in())).unwrap();
    for sql in tables {
        wait(made.run(sql, 1)).unwrap();
    }
    wait(made.run(
        "INSERT INTO orders (id, customer_id, total) VALUES (7, 1, 5), (9, 2, 10)",
        1,
    ))
    .unwrap();
    assert!(made.engine_said().starts_with(engine.display_name()));
    // The table an empty database offers to start with is one it can make.
    let first = crate::db::first_table_sql(made.capabilities().dialect);
    wait(made.run(first.trim_end().trim_end_matches(';'), 1)).unwrap();
    wait(made.run("DROP TABLE new_table", 1)).unwrap();

    // Its rows are changed by their key, as the page read it.
    let table = wait(made.table("main", "orders")).unwrap().unwrap();
    let default = table.details().columns.last().unwrap().default.as_ref();
    assert!(matches!(default, Some(ColumnDefault::Generated { .. })));
    assert_eq!(table.own_key(), [Box::<str>::from("id")]);
    let source = Arc::new(table.source().unwrap());
    let rows = wait(made.open_table_rows(&source, 10)).unwrap();
    let key = key_of(&rows.first, 1, &rows.key_at).unwrap();
    let key: Vec<&str> = key.iter().map(|part| &**part).collect();
    let Some(Cell::Text { text: was, .. }) = rows.first.cell(1, 2) else {
        panic!("the total");
    };
    let mut edits = Edits::default();
    edits.set(&key, "total", Some(was), Some("20"));
    let statements = table.statements(&edits).unwrap().unwrap();
    let applied = wait(made.apply_edits(statements)).unwrap();
    assert_eq!(applied, Applied::Done { rows: 1 });

    // A table with no key is told from others by an id no file has.
    wait(made.run("CREATE TABLE notes (words TEXT)", 1)).unwrap();
    let notes = wait(made.table("main", "notes")).unwrap().unwrap();
    assert_eq!(notes.own_key(), Vec::<Box<str>>::new());
    // `MySQL` gives a row without a key no id at all.
    assert_eq!(notes.source().is_some(), !server);
    wait(made.run("DROP TABLE notes", 1)).unwrap();

    // The AI's own session sees that at once, and changes nothing.
    let ai = wait(AiReader::open(&io, target, signed_in())).unwrap();
    let read = |sql| {
        wait(ai.read(
            sql,
            (AiAccess::Read, &AiScope::everything()),
            Limits::default(),
            (Personal::Sent, Marked::default()),
        ))
    };
    let rows = read("SELECT count(*) FROM orders WHERE total = 20 AND id = 9").unwrap();
    assert_eq!(rows.rows[0][0].as_deref(), Some("1"));
    read("DELETE FROM orders").unwrap_err();
    drop((ai, made));

    // A window on it has its tables, their keys, and no screen a file has
    // no use for.
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        windows::start(cx);
    });
    let opening = Opening::Connect {
        target: Box::new(windows::target_of(&saved)),
        credentials: Box::new(signed_in()),
        label: saved.name.clone(),
        saved: Some(saved),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the list", |cx| {
        shell.read_with(cx, |s, cx| s.explorer.read(cx).is_listed())
    });
    shell.read_with(cx, |s, cx| {
        assert_eq!(
            s.explorer.read(cx).shown(),
            if server {
                ["customers", "orders"]
            } else {
                ["main.customers", "main.orders"]
            }
        );
    });
    a_peek_is_put_away(&shell, cx);
    for (rail, there) in [
        ("rail-questions", true),
        ("rail-optimise", server),
        ("rail-monitor", server),
        ("rail-lake", false),
    ] {
        assert_eq!(cx.debug_bounds(rail).is_some(), there, "{rail}");
    }
    click("page-table-0", cx);
    until(cx, "the table", |cx| {
        shell.read_with(cx, |s, _| {
            let tab = s.active_tab();
            tab.and_then(|tab| tab.object.as_ref()?.table()).is_some()
        })
    });
    // What the page still reads is answered before the program may end.
    shell.read_with(cx, |s, _| {
        wait(s.link.connection().unwrap().fingerprint()).unwrap();
    });
    close(shell, cx);
}

#[gpui::test]
fn a_sqlite_file_is_worked_in(cx: &mut TestAppContext) {
    a_file_is_worked_in(Engine::Sqlite, &SQLITE, cx);
}

#[gpui::test]
fn a_duckdb_file_is_worked_in(cx: &mut TestAppContext) {
    a_file_is_worked_in(Engine::DuckDb, &DUCKDB, cx);
}

/// The token `scripts/test-turso.sh` prints: it opens that server alone.
const TOKEN: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.eyJhIjoicncifQ.s_C6DVZ1Pwh6WS0IccSUXpdaSC9PRydWwYTrNtJCnfEbF_9uPHuVYgU0CwotKHHs3lur-iV_HNq_sA29tYf6Bg";

fn token() -> Credentials {
    Credentials::password(Password::Given(TOKEN.into()))
}

/// Not beside `sequelizer-turso`'s own server tests: that server has one
/// database, which each of them makes anew.
#[gpui::test]
fn a_turso_database_is_worked_in(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    let saved = saved_file(&local, Engine::Turso, "http://127.0.0.1:5530");
    let target = windows::target_of(&saved);

    let refused = |credentials| {
        let open = Connection::open(&io, target.clone(), credentials);
        wait(open).unwrap_err().connect_problem()
    };
    assert_eq!(refused(nothing()), ConnectProblem::PasswordNeeded);
    let wrong = Credentials::password(Password::Given("ey.no.such".into()));
    assert_eq!(refused(wrong), ConnectProblem::PasswordRefused);

    let made = wait(Connection::open(&io, target.clone(), token())).unwrap();
    assert_eq!(made.token_changes(), Some(true));
    let clear = |made: &Connection| {
        for name in [
            "VIEW IF EXISTS big_orders",
            "VIEW IF EXISTS broken",
            "TABLE IF EXISTS tags",
            "TABLE IF EXISTS log",
            "TABLE IF EXISTS orders",
            "TABLE IF EXISTS customers",
        ] {
            wait(made.run(&format!("DROP {name}"), 1)).unwrap();
        }
    };
    clear(&made);
    is_worked_in((io, local), (saved, target.clone()), token, &SQLITE, cx);
    clear(&made);
}

/// The card of a table's columns, opened from its menu, has a button that
/// puts it away: whoever used the mouse may not know Esc does.
fn a_peek_is_put_away(shell: &gpui::Entity<Shell>, cx: &mut gpui::VisualTestContext) {
    let explorer = shell.read_with(cx, |shell, _| shell.explorer.clone());
    explorer.update(cx, super::super::explorer::Explorer::peek_at_first);
    cx.run_until_parked();
    assert!(cx.debug_bounds("peek-close").is_some());
    click("peek-close", cx);
    assert!(cx.debug_bounds("peek-close").is_none(), "put away");
}

/// The card saying what a new connection was saved as is put away by its
/// button, and goes by itself once there was time to read it.
#[gpui::test]
fn the_card_of_what_was_saved_goes_away(cx: &mut TestAppContext) {
    use super::super::arrived::{ArrivedView, Opened};

    cx.executor().allow_parking();
    let local = Local::start(None).unwrap();
    let saved = saved_file(&local, Engine::Sqlite, "/nowhere/shop.db");
    cx.update(|cx| cx.set_global(local));
    let opened = |saved: &SavedConnection| Opened {
        label: "shop".into(),
        saved: Some((saved.clone(), true)),
    };
    let first = opened(&saved);
    let (_, shown) = cx.add_window_view(|_, cx| ArrivedView::new(first, cx));
    shown.run_until_parked();
    assert!(shown.debug_bounds("arrived-close").is_some());
    click("arrived-close", shown);
    assert!(shown.debug_bounds("arrived-close").is_none(), "put away");

    let (_, shown) = cx.add_window_view(|_, cx| ArrivedView::new(opened(&saved), cx));
    shown.run_until_parked();
    assert!(shown.debug_bounds("arrived-close").is_some());
    shown
        .executor()
        .advance_clock(std::time::Duration::from_secs(11));
    shown.run_until_parked();
    assert!(
        shown.debug_bounds("arrived-close").is_none(),
        "gone by itself"
    );
}
