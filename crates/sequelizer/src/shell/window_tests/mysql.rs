//! A window on `MySQL` and on `MariaDB` (`scripts/test-mysql.sh`): worked
//! in as any database is, with the sections a server has.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_context::meaning::Comments;
use sequelizer_context::{Name, TableKind};
use sequelizer_engine::result::{Cell, Outcome};
use sequelizer_engine::{Dialect, Engine, ObjectKind};

use super::file::{is_worked_in, saved};
use super::{click, close, target, until};
use crate::db::server_tests::wait;
use crate::db::{Connection, Credentials, Password, Target};
use crate::io::Io;
use crate::local::Local;
use crate::shell::{Shell, Shown};
use crate::windows::{self, Opening};

const TABLES: [&str; 3] = [
    "CREATE TABLE customers (id INTEGER PRIMARY KEY, name VARCHAR(40))",
    "INSERT INTO customers VALUES (1, 'Ada'), (2, 'Grace')",
    "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER, \
     total DECIMAL(10,2), with_tax DECIMAL(10,2) GENERATED ALWAYS AS (total * 1.2), \
     FOREIGN KEY (customer_id) REFERENCES customers(id))",
];

fn password() -> Credentials {
    Credentials::password(Password::Given("sqz".into()))
}

fn on((server, port): (Engine, u16), name: &str) -> Target {
    Target {
        server,
        host: "127.0.0.1".into(),
        port,
        user: "root".into(),
        database: name.into(),
        ..target()
    }
}

/// A database of that name, made anew, and the connection that made it.
fn fresh(io: &Io, like: &Target, name: &str) -> Connection {
    let mut target = like.clone();
    target.database = "mysql".into();
    let admin = wait(Connection::open(io, target, password())).unwrap();
    for sql in [
        format!("DROP DATABASE IF EXISTS {name}"),
        format!("CREATE DATABASE {name}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    admin
}

fn gone(admin: &Connection, name: &str) {
    wait(admin.run(&format!("DROP DATABASE {name}"), 1)).unwrap();
}

fn a_server_is_worked_in(server: (Engine, u16), name: &'static str, cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    let to = ("127.0.0.1", server.1, name, "root");
    let saved = saved(&local, server.0, None, to);
    let target = windows::target_of(&saved);
    let admin = fresh(&io, &target, name);
    is_worked_in((io, local), (saved, target), password, &TABLES, cx);
    gone(&admin, name);
}

#[gpui::test]
fn a_mysql_server_is_worked_in(cx: &mut TestAppContext) {
    a_server_is_worked_in((Engine::MySql, 5584), "sqz_window_mysql", cx);
}

#[gpui::test]
fn a_mariadb_server_is_worked_in(cx: &mut TestAppContext) {
    a_server_is_worked_in((Engine::MariaDb, 5618), "sqz_window_mariadb", cx);
}

/// Which of the two answers is the server's to say, whichever was picked.
#[test]
fn the_server_says_which_engine_it_is() {
    let io = Io::start().unwrap();
    for (picked, port, answers, dialect) in [
        (Engine::MySql, 5618, Engine::MariaDb, Dialect::MariaDb),
        (Engine::MariaDb, 5584, Engine::MySql, Dialect::MySql),
    ] {
        let target = on((picked, port), "mysql");
        let open = wait(Connection::open(&io, target, password())).unwrap();
        assert_eq!(open.engine(), answers);
        assert_eq!(open.capabilities().dialect, dialect);
    }
}

fn window<'a>(
    server: (Engine, u16),
    name: &'static str,
    made: &[&str],
    cx: &'a mut TestAppContext,
) -> (Connection, Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    let kept = saved(
        &local,
        server.0,
        None,
        ("127.0.0.1", server.1, name, "root"),
    );
    let target = windows::target_of(&kept);
    let admin = fresh(&io, &target, name);
    let setup = wait(Connection::open(&io, target.clone(), password())).unwrap();
    for sql in TABLES.iter().chain(made) {
        wait(setup.run(sql, 1)).unwrap();
    }
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        windows::start(cx);
    });
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(password()),
        label: "shop".into(),
        saved: Some(kept),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the list", |cx| {
        shell.read_with(cx, |s, cx| s.explorer.read(cx).is_listed())
    });
    (admin, shell, cx)
}

fn sql_shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        s.active_tab().unwrap().editor.read(cx).text().to_owned()
    })
}

fn whoever_holds_others_up_is_ended(
    server: (Engine, u16),
    name: &'static str,
    cx: &mut TestAppContext,
) {
    let (admin, shell, cx) = window(server, name, &[], cx);
    let open = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let target = on(server, name);
            wait(Connection::open(cx.global::<Io>(), target, password())).unwrap()
        })
    };
    let holder = open(cx);
    let Ok(Outcome::Rows(read)) = wait(holder.run("SELECT CONNECTION_ID()", 1)) else {
        panic!("the session says its id");
    };
    let Some(Cell::Text { text, .. }) = read.first.cell(0, 0) else {
        panic!("an id");
    };
    let id: i32 = text.parse().unwrap();
    for sql in ["BEGIN", "UPDATE customers SET name = 'Joan' WHERE id = 1"] {
        wait(holder.run(sql, 1)).unwrap();
    }
    let waiter = open(cx);
    let waiter = std::thread::spawn(move || {
        wait(waiter.run("UPDATE customers SET name = 'Mary' WHERE id = 1", 1)).is_ok()
    });

    click("rail-monitor", cx);
    until(cx, "the way to end it", |cx| {
        cx.debug_bounds("monitor-end").is_some()
    });
    click("monitor-end", cx);
    let sql = sql_shown(&shell, cx);
    assert!(sql.ends_with(&format!("KILL {id};")), "{sql}");
    assert!(!waiter.is_finished(), "nothing ran by itself");
    click("run", cx);
    until(cx, "what came of it", |cx| {
        cx.debug_bounds("monitor-ended").is_some()
    });
    assert!(waiter.join().unwrap(), "whoever waited went on");
    close(shell, cx);
    gone(&admin, name);
}

#[gpui::test]
fn whoever_holds_others_up_on_mysql_is_ended(cx: &mut TestAppContext) {
    whoever_holds_others_up_is_ended((Engine::MySql, 5584), "sqz_window_stuck", cx);
}

#[gpui::test]
fn whoever_holds_others_up_on_mariadb_is_ended(cx: &mut TestAppContext) {
    whoever_holds_others_up_is_ended((Engine::MariaDb, 5618), "sqz_window_stuck", cx);
}

/// What is known of a table opens as SQL that changes nothing but its
/// comments: a column's are part of what the column is.
#[gpui::test]
fn comments_open_as_sql_that_keeps_the_columns(cx: &mut TestAppContext) {
    let name = "sqz_window_comments";
    let refunds = "CREATE TABLE refunds (id int NOT NULL AUTO_INCREMENT PRIMARY KEY, \
                   reason varchar(20) NOT NULL DEFAULT 'none' COMMENT 'old')";
    let (admin, shell, cx) = window((Engine::MySql, 5584), name, &[refunds], cx);
    let comments = Comments {
        table: Some("One refund".to_owned()),
        columns: vec![("reason".into(), "Why it came back".to_owned())],
        kind: TableKind::Table,
    };
    shell.update_in(cx, |shell, window, cx| {
        shell.open_comments(Name::new("main", "refunds"), &comments, window, cx);
    });
    until(cx, "the SQL", |cx| {
        shell.read_with(cx, |s, _| {
            s.active_tab().is_some_and(|tab| tab.comments.is_some())
        })
    });
    let sql = sql_shown(&shell, cx);
    assert!(
        sql.contains("`reason` varchar(20) NOT NULL DEFAULT 'none' COMMENT 'Why it came back'"),
        "{sql}"
    );
    click("run", cx);
    until(cx, "it to have run", |cx| {
        shell.read_with(cx, |s, _| {
            let connection = s.link.connection().unwrap();
            let table = wait(connection.table("main", "refunds")).unwrap().unwrap();
            let columns = &table.details().columns;
            columns[1].comment.as_deref() == Some("Why it came back")
        })
    });
    // The window hears of it after the server has done it, and asks before it
    // closes on a statement still running.
    until(cx, "the window to hear it is over", |cx| {
        shell.read_with(cx, |s, _| s.active_tab().unwrap().running.is_none())
    });
    close(shell, cx);
    gone(&admin, name);
}

/// Whatever the list has, pressed, has a page of its own.
fn every_kind_opens(server: (Engine, u16), name: &'static str, cx: &mut TestAppContext) {
    let made = [
        "CREATE VIEW named AS SELECT name FROM customers",
        "CREATE FUNCTION twice(n INTEGER) RETURNS INTEGER DETERMINISTIC RETURN n * 2",
        "CREATE TRIGGER note BEFORE INSERT ON orders FOR EACH ROW SET NEW.total = 1",
        "CREATE EVENT tidy ON SCHEDULE EVERY 1 DAY DO DELETE FROM orders WHERE id < 0",
    ];
    let (admin, shell, cx) = window(server, name, &made, cx);
    let kinds = shell.read_with(cx, |s, _| s.can().work_kinds().collect::<Vec<_>>());
    let listed: Vec<(String, ObjectKind)> = shell.read_with(cx, |s, cx| {
        let objects = s.explorer.read(cx).listing().objects().iter();
        objects.map(|o| (o.name.to_string(), o.kind)).collect()
    });
    for kind in kinds.into_iter().filter(|kind| *kind != ObjectKind::Table) {
        let Some((object, _)) = listed.iter().find(|(_, of)| *of == kind) else {
            // MySQL has no sequences, and none was made on MariaDB.
            assert_eq!(kind, ObjectKind::Sequence);
            continue;
        };
        shell.update_in(cx, |s, window, cx| {
            s.open_object("main", object, kind, true, false, window, cx);
        });
        until(cx, object, |cx| {
            shell.read_with(cx, |s, cx| {
                match s.active_tab().and_then(|tab| tab.object.as_ref()) {
                    Some(tab) => {
                        matches!(&tab.view, Shown::Other(view) if view.read(cx).kind() == kind
                            && view.read(cx).is_shown())
                    }
                    None => false,
                }
            })
        });
    }
    close(shell, cx);
    gone(&admin, name);
}

#[gpui::test]
fn every_kind_a_mysql_server_lists_opens(cx: &mut TestAppContext) {
    every_kind_opens((Engine::MySql, 5584), "sqz_window_kinds", cx);
}

#[gpui::test]
fn every_kind_a_mariadb_server_lists_opens(cx: &mut TestAppContext) {
    every_kind_opens((Engine::MariaDb, 5618), "sqz_window_kinds", cx);
}
