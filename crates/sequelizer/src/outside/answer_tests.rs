//! What another AI app is answered, on a real file: nothing it wasn't
//! shared, no column marked personal, no change, and all of it kept.

use std::time::{Duration, Instant, SystemTime};

use gpui::{App, TestAppContext};
use sequelizer_context::Name;
use sequelizer_engine::json::quoted;
use sequelizer_engine::{AiAccess, AiPrivacy, AiScope, Engine, Personal, Protection, TlsMode};
use sequelizer_store::{ConnectionSettings, Joining, Write, database_key};

use super::*;
use crate::db::{Connection, Password};
use sequelizer_mcp::wire::{Asked, asked};

/// The app, with one file saved, its tables read, and `note` marked
/// personal in Meaning. Nothing is shared yet.
struct Shop {
    saved: SavedConnection,
    readers: Readers,
    folder: std::path::PathBuf,
}

const TABLES: [&str; 4] = [
    "CREATE TABLE orders (id INTEGER PRIMARY KEY, status TEXT, note TEXT)",
    "INSERT INTO orders VALUES (1, 'p', 'marker-zq'), (2, 'p', 'marker-zq'), (3, 's', NULL)",
    "CREATE TABLE payroll (id INTEGER PRIMARY KEY, amount INTEGER)",
    "INSERT INTO payroll VALUES (1, 777001)",
];
const MEANING: &str = "# sequelizer facts 1\ncolumns:\n  status:\n    means: \"How far it is\"\n  \
                       note:\n    personal: yes\n";

fn note(sql: &str) -> Audit<'_> {
    Audit {
        scope: Scope {
            connection: "shop",
            database: "shop",
        },
        actor: Actor::Person,
        surface: Surface::Work,
        sql,
        question: None,
        approved_by: None,
        outcome: "ok",
    }
}

/// Asks the store's thread, and waits.
fn stored<T: Send + 'static>(
    cx: &TestAppContext,
    ask: impl FnOnce(&mut Store) -> T + Send + 'static,
) -> T {
    let asking = cx.read(|cx| cx.global::<Local>().ask(ask));
    cx.foreground_executor().block_on(asking).unwrap()
}

fn until(cx: &TestAppContext, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if cx.read(&done) {
            return;
        }
        assert!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn app(for_what: &str, cx: &TestAppContext) -> Shop {
    cx.executor().allow_parking();
    let name = format!("sqz-outside-{}-{for_what}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("shop.db").to_string_lossy().into_owned();
    cx.update(|cx| {
        cx.set_global(Io::start().unwrap());
        cx.set_global(Local::start(None).unwrap());
        ai_switch::start(cx);
    });
    let saved = stored(cx, move |store| {
        let environment = store.environments().unwrap().first().unwrap().id;
        let settings = ConnectionSettings {
            name: "shop",
            engine: Engine::Sqlite,
            host: "",
            port: 0,
            database: "shop",
            user: "",
            tls: TlsMode::Off,
            environment,
            // Converse may run nothing: this has no say in what is shared.
            ai_access: AiAccess::SuggestOnly,
            way: None,
            joining: Joining::New("shop"),
            replica: false,
            password: &PasswordFrom::System,
            lake: None,
            keys: None,
            file: Some(&file),
        };
        store.save_connection(None, &settings).unwrap();
        store.connections().unwrap().pop().unwrap()
    });
    let mut target = windows::target_of(&saved);
    if let Some(file) = &mut target.file {
        file.make = true;
    }
    let block = cx.foreground_executor();
    let made = cx.read(|cx| {
        let signed_in = Credentials::password(Password::None);
        Connection::open(cx.global::<Io>(), target, signed_in)
    });
    let made = block.block_on(made).unwrap();
    for sql in TABLES {
        block.block_on(made.run(sql, 1)).unwrap();
    }
    let (fingerprint, catalog) = block.block_on(made.catalog()).unwrap();
    let group = saved.group.id;
    stored(cx, move |store| {
        let now = SystemTime::now();
        let here = note("").scope;
        store
            .note_catalog(here, &fingerprint, &catalog, now)
            .unwrap();
        let key = database_key(group);
        let team = Scope {
            connection: &key,
            database: "",
        };
        let write = Write {
            text: MEANING,
            shape: None,
            by_ai: false,
            what: "You said so",
            at: now,
        };
        let orders = Name::new("main", "orders");
        store.write_knowledge(team, Some(&orders), write).unwrap();
    });
    Shop {
        saved,
        readers: Readers::default(),
        folder,
    }
}

impl Shop {
    fn share(&self, level: Sharing, cx: &TestAppContext) {
        let id = self.saved.id;
        stored(cx, move |store| {
            let so = note("-- shared");
            store
                .set_ai_shared(id, Protection::Personal, level, &so)
                .unwrap();
        });
    }

    /// As Claude Code asks `tool`, with `arguments`.
    fn ask(&mut self, tool: &str, arguments: &[(&str, &str)], cx: &TestAppContext) -> Said {
        let arguments: Vec<String> = arguments
            .iter()
            .map(|(name, value)| format!("{}:{}", quoted(name), quoted(value)))
            .collect();
        let line = format!(
            r#"{{"app":"Claude Code","tool":"{tool}","arguments":{{{}}}}}"#,
            arguments.join(",")
        );
        let Some(Asked::Tool(request)) = asked(&line) else {
            panic!("{line}");
        };
        let here = cx.to_async();
        let answering = answer(&request, &mut self.readers, &here);
        cx.foreground_executor().block_on(answering)
    }

    fn sql(&mut self, sql: &str, cx: &TestAppContext) -> Said {
        self.ask("run_query", &[("database", "shop"), ("sql", sql)], cx)
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.folder).ok();
    }
}

#[gpui::test]
fn a_database_that_isnt_shared_isnt_there(cx: &TestAppContext) {
    let mut app = app("unshared", cx);
    let shop = [("database", "shop · local"), ("table", "orders")];
    // Not turned on, though one is shared.
    app.share(Sharing::Rows, cx);
    assert_eq!(app.ask("list_databases", &[], cx).text, NOTHING_SHARED);

    cx.update(|cx| ai_switch::turn_outside(true, cx));
    until(cx, "it on", |cx| {
        ai_switch::read(cx).is_some_and(|s| s.outside)
    });
    let listed = app.ask("list_databases", &[], cx);
    assert_eq!(listed.text, "shop · local (SQLite): you may run reads");
    assert!(!app.ask("describe_table", &shop, cx).failed);

    // Turned on, and nothing shared; or AI off there. Both say nothing of it.
    app.share(Sharing::Nothing, cx);
    for _ in 0..2 {
        for (tool, arguments) in [("list_databases", &[][..]), ("describe_table", &shop)] {
            assert_eq!(app.ask(tool, arguments, cx).text, NOTHING_SHARED);
        }
        assert_eq!(app.sql("SELECT 1", cx).text, NOTHING_SHARED);
        app.share(Sharing::Rows, cx);
        let saved = app.saved.clone();
        cx.update(|cx| ai_switch::turn_connection(saved, false, cx));
    }
}

#[gpui::test]
fn tables_alone_are_told_with_their_meaning_and_nothing_runs(cx: &TestAppContext) {
    let mut app = app("tables", cx);
    cx.update(|cx| ai_switch::turn_outside(true, cx));
    app.share(Sharing::Tables, cx);
    let told = app.ask(
        "describe_table",
        &[("database", "Shop, Local"), ("table", "orders")],
        cx,
    );
    assert!(
        told.text.contains("status") && told.text.contains("How far it is"),
        "{told:?}"
    );
    let found = app.ask(
        "find_tables",
        &[("database", "shop"), ("words", "payroll")],
        cx,
    );
    assert!(found.text.contains("payroll"), "{found:?}");

    for tool in ["run_query", "explain"] {
        let shop = [("database", "shop"), ("sql", "SELECT id FROM orders")];
        let refused = app.ask(tool, &shop, cx);
        assert!(
            refused.failed && refused.text.contains("open_in_query"),
            "{refused:?}"
        );
    }
    assert!(app.readers.open.is_empty(), "nothing was connected to");
    let kept = stored(cx, |store| store.asked_outside(9).unwrap());
    assert_eq!(kept.len(), 2);
    assert!(
        kept.iter()
            .all(|one| &*one.outcome == "not run, only its tables are shared")
    );
}

#[gpui::test]
fn rows_are_read_without_what_is_personal_and_nothing_is_changed(cx: &TestAppContext) {
    let mut app = app("rows", cx);
    cx.update(|cx| ai_switch::turn_outside(true, cx));
    app.share(Sharing::Rows, cx);
    let id = app.saved.id;
    // Converse may be sent personal columns here; another app still isn't.
    stored(cx, move |store| {
        let sent = AiPrivacy {
            personal: Personal::Sent,
            ..AiPrivacy::default_for(Protection::Personal)
        };
        store.set_ai_privacy(id, sent, &note("-- privacy")).unwrap();
    });
    let rows = app.sql("SELECT id, status FROM orders ORDER BY id", cx);
    assert!(!rows.failed && rows.text.contains("1\tp"), "{rows:?}");
    // SQLite can't leave one column out, so it refuses the whole read.
    for tells in [
        "SELECT id, note FROM orders",
        "SELECT * FROM orders",
        "SELECT count(*) FROM orders WHERE note LIKE 'marker%'",
    ] {
        let said = app.sql(tells, cx);
        assert!(said.failed && !said.text.contains("marker-zq"), "{said:?}");
    }

    for change in [
        "DELETE FROM orders",
        "DROP TABLE orders",
        "WITH gone AS (SELECT 1) DELETE FROM orders",
        "PRAGMA user_version = 7",
        "SELECT 1; DELETE FROM orders",
    ] {
        assert!(app.sql(change, cx).failed, "{change}");
    }
    let count = app.sql("SELECT count(*) AS n FROM orders", cx);
    assert!(count.text.contains("\n3\n"), "{count:?}");

    // What the AI may read holds for other apps too.
    stored(cx, move |store| {
        let orders = AiScope::parse("main.orders").unwrap();
        let so = note("-- scope");
        store
            .set_ai_scope(id, Protection::Personal, &orders, &so)
            .unwrap();
    });
    let outside = app.sql("SELECT amount FROM payroll", cx);
    assert!(
        outside.failed && !outside.text.contains("777001"),
        "{outside:?}"
    );
    let payroll = [("database", "shop"), ("table", "payroll")];
    assert!(app.ask("describe_table", &payroll, cx).failed);

    let kept = stored(cx, |store| store.asked_outside(99).unwrap());
    assert_eq!(kept.len(), 11, "{kept:#?}");
    let first = kept.last().unwrap();
    assert_eq!(&*first.app, "Claude Code");
    assert!(first.outcome.starts_with("sent 3 rows · "), "{first:?}");

    // One connection for all of it, closed once it is no longer shared.
    assert_eq!(app.readers.open.len(), 1);
    app.share(Sharing::Tables, cx);
    app.ask("list_databases", &[], cx);
    assert!(app.readers.open.is_empty());
}

#[gpui::test]
fn sql_put_before_the_person_opens_unrun_in_a_window_of_its_own(cx: &TestAppContext) {
    let mut app = app("opened", cx);
    cx.update(|cx| {
        windows::start(cx);
        ai_switch::turn_outside(true, cx);
    });
    app.share(Sharing::Tables, cx);
    let shop = [("database", "shop"), ("sql", "DELETE FROM orders")];
    let opened = app.ask("open_in_query", &shop, cx);
    assert!(
        !opened.failed && opened.text.contains("not run"),
        "{opened:?}"
    );
    let id = app.saved.id;
    until(cx, "its window", |cx| windows::open_ids(cx).contains(&id));
    let long = "x".repeat(LONGEST_SQL + 1);
    let long = app.ask("open_in_query", &[("database", "shop"), ("sql", &long)], cx);
    assert!(long.failed);

    app.share(Sharing::Rows, cx);
    let count = app.sql("SELECT count(*) AS n FROM orders", cx);
    assert!(count.text.contains("\n3\n"), "{count:?}");
}
