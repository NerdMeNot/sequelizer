//! A server read, changed and looked into as the app does it.
//! `scripts/test-turso.sh` starts it.
#![cfg(feature = "server-tests")]
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sequelizer_engine::edit::{Applied, Refusal, Statement};
use sequelizer_engine::import::{self, Imported, Record};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::{Cell, Limits, Page};
use sequelizer_engine::rows::TableQuery;
use sequelizer_engine::{
    AiAccess, AiScope, ConnectProblem, Dialect, Marked, MarkedColumn, ObjectDetails, ObjectKind,
    Personal, Transaction,
};
use sequelizer_sqlite::Ran;
use sequelizer_sqlite::drafted::Finish;
use sequelizer_turso::{Address, AiTurso, Error, Reading, Turso};
use tokio::runtime::{Builder, Handle};
use tokio::sync::oneshot;

const AT: &str = "http://127.0.0.1:5530";
const FULL: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.eyJhIjoicncifQ.s_C6DVZ1Pwh6WS0IccSUXpdaSC9PRydWwYTrNtJCnfEbF_9uPHuVYgU0CwotKHHs3lur-iV_HNq_sA29tYf6Bg";
const READS: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.eyJhIjoicm8ifQ.pH7kzK-6kHmlbP78ksla6OhCaz5dqbTlpsBFRxIvcrM8FcHzTAXZBYjS27mT7IkP_v9wrg3vSAV9pqpQ-SXbDg";

const SHOP: &str = "
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);
CREATE TABLE orders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  customer_id INT NOT NULL REFERENCES customers ON DELETE CASCADE,
  total DECIMAL(10,2) CONSTRAINT not_less CHECK (total >= 0),
  placed_at DATETIME,
  code TEXT UNIQUE
);
CREATE INDEX orders_by_customer ON orders (customer_id, placed_at DESC);
CREATE TABLE tags (tag TEXT, order_id INT, PRIMARY KEY (tag, order_id)) WITHOUT ROWID;
CREATE TABLE log (what TEXT);
CREATE TRIGGER logged AFTER DELETE ON orders BEGIN INSERT INTO log VALUES (old.id); END;
CREATE VIEW big_orders AS SELECT id, total FROM orders WHERE total > 100;
CREATE VIEW broken AS SELECT * FROM gone;
INSERT INTO customers VALUES (1, 'Ada', 'London'), (2, 'Bo', NULL), (3, 'Cy', 'Oslo');
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
  INSERT INTO orders (customer_id, total, placed_at, code)
  SELECT 1 + i % 3, i * 1.5, datetime('2026-01-01', '+' || i || ' hours'), 'c' || i FROM n;
INSERT INTO tags VALUES ('b', 1), ('a', 2);
";

/// Turso's cloud refuses it as a `PRAGMA`.
const VERSION: &str = "SELECT schema_version FROM pragma_schema_version";

/// The server has one database: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

struct Shop {
    turso: Turso,
    io: Io,
    _one: MutexGuard<'static, ()>,
}

fn address() -> Address {
    let at = std::env::var("SEQUELIZER_TURSO_URL");
    Address::read(at.as_deref().unwrap_or(AT)).unwrap()
}

/// The token that may change things there. A server other than the script's
/// is named by `SEQUELIZER_TURSO_URL`: only ever a database for this alone,
/// as each test empties it.
fn full() -> String {
    std::env::var("SEQUELIZER_TURSO_TOKEN").unwrap_or_else(|_| FULL.to_owned())
}

/// The app's IO runtime: one thread, which drives everything.
struct Io {
    handle: Handle,
    _until: oneshot::Sender<()>,
}

fn io() -> Io {
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let handle = runtime.handle().clone();
    let (until, over) = oneshot::channel::<()>();
    std::thread::spawn(move || runtime.block_on(over).ok());
    Io {
        handle,
        _until: until,
    }
}

fn shop() -> Shop {
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let io = io();
    let turso = Turso::open(&io.handle, address(), Some(&full())).unwrap();
    for kind in ["view", "table"] {
        let listed = format!(
            "SELECT name FROM sqlite_schema WHERE type = '{kind}' AND name NOT LIKE 'sqlite_%' \
             AND name NOT LIKE 'libsql_%' ORDER BY name IN ('customers')"
        );
        for row in read(&turso, &listed) {
            let name = row[0].as_deref().unwrap();
            turso
                .run(&format!("DROP {kind} IF EXISTS \"{name}\""))
                .unwrap();
        }
    }
    for range in sequelizer_sql::statements(Dialect::Sqlite, SHOP) {
        turso.run(&SHOP[range]).unwrap();
    }
    turso.catalog().unwrap();
    Shop {
        turso,
        io,
        _one: one,
    }
}

fn cells(page: &Page, columns: usize) -> Vec<Vec<Option<String>>> {
    (0..page.rows())
        .map(|row| {
            (0..columns)
                .map(|column| match page.cell(row, column).unwrap() {
                    Cell::Null => None,
                    Cell::Text { text, .. } => Some(text.to_owned()),
                })
                .collect()
        })
        .collect()
}

fn read(turso: &Turso, sql: &str) -> Vec<Vec<Option<String>>> {
    let Ran::Rows(mut rows) = turso.run(sql).unwrap() else {
        panic!("no rows: {sql}");
    };
    let width = rows.columns().len();
    cells(&rows.fetch(0, 10_000).unwrap(), width)
}

fn one(turso: &Turso, sql: &str) -> String {
    read(turso, sql)[0][0].clone().unwrap()
}

fn done(turso: &Turso, sql: &str) -> Option<u64> {
    match turso.run(sql).unwrap() {
        Ran::Done { rows } => rows,
        Ran::Rows(_) => panic!("rows: {sql}"),
    }
}

#[test]
fn what_keeps_it_from_opening_is_told_apart() {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let io = io();
    let open = |at: &str, token| {
        let error = Turso::open(&io.handle, Address::read(at).unwrap(), token).unwrap_err();
        assert!(!error.to_string().contains("eyJ"), "{error}");
        error.connect_problem()
    };
    assert_eq!(open(AT, None), ConnectProblem::PasswordNeeded);
    assert_eq!(open(AT, Some("eyJ.x.y")), ConnectProblem::PasswordRefused);
    assert_eq!(open(AT, Some("a\nb")), ConnectProblem::PasswordRefused);
    // There, but not encrypted, which was asked for.
    let encrypted = AT.replace("http://", "https://");
    assert_eq!(open(&encrypted, None), ConnectProblem::NoTls);
    assert_eq!(
        open("http://127.0.0.1:9", None),
        ConnectProblem::Unreachable
    );
    assert_eq!(
        open("libsql://nowhere.invalid", None),
        ConnectProblem::UnknownHost
    );
    // The script's own server, whichever one the rest are on.
    let here = Address::read(AT).unwrap();
    let turso = Turso::open(&io.handle, here, Some(READS)).unwrap();
    assert!(!turso.can_write());
    let refused = turso.run("CREATE TABLE x (a)").unwrap_err();
    assert!(refused.to_string().contains("only reads"), "{refused}");
    assert!(
        Turso::open(&io.handle, address(), Some(&full()))
            .unwrap()
            .can_write()
    );
}

#[test]
fn rows_are_read_a_page_at_a_time() {
    let shop = shop();
    let turso = &shop.turso;
    let Ran::Rows(mut rows) = turso
        .run("SELECT id, total * 2 AS twice, placed_at, code FROM orders -- all\n;")
        .unwrap()
    else {
        panic!("rows");
    };
    let types: Vec<_> = rows.columns().iter().map(|c| &*c.type_name).collect();
    assert_eq!(types, ["INTEGER", "REAL", "DATETIME", "TEXT"]);
    assert_eq!(
        cells(&rows.fetch(2_500, 1).unwrap(), 1)[0][0].as_deref(),
        Some("2501")
    );
    assert_eq!(rows.count().unwrap(), 3_000);
    // More than one read goes to: the rest is asked for again.
    let Ran::Rows(mut rows) = turso
        .run(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 900000) \
              SELECT i, 'row ' || i FROM n",
        )
        .unwrap()
    else {
        panic!("rows");
    };
    assert_eq!(
        cells(&rows.fetch(0, 1).unwrap(), 1)[0][0].as_deref(),
        Some("1")
    );
    assert_eq!(rows.known_len(), None);
    let later = rows.fetch(300_000, 2).unwrap();
    assert_eq!(cells(&later, 2)[1][1].as_deref(), Some("row 300002"));
    // Named alike, and in the order asked for.
    let twice = "SELECT id, total AS id FROM orders ORDER BY total DESC;";
    let (columns, page) = turso.read_only_rows(twice, 2).unwrap();
    let names: Vec<_> = columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["id", "id"]);
    assert_eq!(cells(&page, 1)[1][0].as_deref(), Some("2999"));
    // Larger than the server puts in one answer.
    let large = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40) \
                 SELECT i, hex(zeroblob(250000)) FROM n";
    let (_, page) = turso.read_only_rows(large, 40).unwrap();
    assert_eq!(cells(&page, 1)[39][0].as_deref(), Some("40"));
    assert!(
        turso
            .explain(large, Explain::Run)
            .unwrap()
            .execution_ms
            .unwrap()
            > 0.0
    );
}

#[test]
fn values_and_what_a_statement_did_are_told() {
    let shop = shop();
    let turso = &shop.turso;
    assert_eq!(
        read(
            turso,
            "SELECT 1.0, x'00ff', NULL, 'é', -9223372036854775808, 0.1 + 0.2"
        )[0],
        [
            Some("1.0".into()),
            Some("x'00ff'".into()),
            None,
            Some("é".into()),
            Some("-9223372036854775808".into()),
            Some("0.30000000000000004".into())
        ]
    );
    assert_eq!(
        done(turso, "UPDATE orders SET total = 1 WHERE id < 3"),
        Some(2)
    );
    assert_eq!(done(turso, "CREATE TABLE x (a)"), None);
    assert_eq!(
        read(turso, "INSERT INTO x VALUES (1), (2) RETURNING a"),
        [[Some("1".into())], [Some("2".into())]]
    );
    // It ran once.
    assert_eq!(one(turso, "SELECT count(*) FROM x"), "2");
    let sql = "SELECT nope FROM orders";
    let error = turso.run(sql).unwrap_err();
    assert_eq!(
        (&*error.to_string(), error.at()),
        ("no such column: nope", Some(7))
    );
    for (sql, words) in [
        ("VACUUM", "this server doesn't run VACUUM"),
        ("SELECT 1; DELETE FROM x", "more than one statement"),
        ("DELETE FROM x; SELECT 1", "more than one statement"),
        ("SELECT ?1", "parameter"),
        ("selec 1", "syntax error"),
    ] {
        let error = turso.run(sql).unwrap_err().to_string();
        assert!(error.contains(words), "{sql}: {error}");
    }
}

#[test]
fn a_transaction_outlives_a_mistake_and_a_page() {
    let shop = shop();
    let turso = &shop.turso;
    turso.run("BEGIN").unwrap();
    assert_eq!(turso.transaction(), Transaction::Open);
    done(turso, "DELETE FROM orders WHERE id > 1000");
    for wrong in [
        "selec 1",
        "SELECT * FROM (",
        "SELECT nope",
        "INSERT INTO tags VALUES ('a', 2)",
    ] {
        assert!(turso.run(wrong).is_err(), "{wrong}");
        assert_eq!(turso.transaction(), Transaction::Open, "{wrong}");
    }
    // Left midway, and read around it.
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT i FROM n";
    let Ran::Rows(mut rows) = turso.run(endless).unwrap() else {
        panic!("rows");
    };
    rows.fetch(0, 1).unwrap();
    drop(rows);
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "1000");
    assert_eq!(done(turso, "ROLLBACK"), None);
    assert_eq!(turso.transaction(), Transaction::Idle);
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    turso.run("BEGIN").unwrap();
    done(turso, "DELETE FROM orders WHERE id > 1000");
    turso.run("COMMIT").unwrap();
    assert_eq!(turso.transaction(), Transaction::Idle);
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "1000");
}

#[test]
fn a_transaction_the_server_ended_is_said_to_be_over() {
    let shop = shop();
    let turso = &shop.turso;
    turso.run("BEGIN IMMEDIATE").unwrap();
    done(turso, "DELETE FROM orders");
    std::thread::sleep(Duration::from_secs(12));
    let error = turso.run("COMMIT").unwrap_err().to_string();
    assert!(error.contains("nothing in it was kept"), "{error}");
    assert_eq!(turso.transaction(), Transaction::Idle);
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
}

#[test]
fn a_query_is_stopped_from_another_thread() {
    let shop = shop();
    let turso = &shop.turso;
    let canceller = turso.canceller();
    let long = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                SELECT count(*) FROM n";
    let started = Instant::now();
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            canceller.cancel();
        });
        turso.run(long).map(drop).unwrap_err()
    });
    assert!(error.interrupted(), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // Nothing runs: nothing is stopped by it later.
    canceller.cancel();
    assert_eq!(one(turso, "SELECT 1"), "1");
}

#[test]
fn what_is_there_is_listed_and_known_in_results() {
    let shop = shop();
    let turso = &shop.turso;
    // What the server keeps of a vector index is no table of the person's.
    done(turso, "ALTER TABLE customers ADD COLUMN near F32_BLOB(2)");
    done(
        turso,
        "CREATE INDEX alike ON customers (libsql_vector_idx(near))",
    );
    let listing = turso.tables().objects().unwrap();
    done(turso, "DROP INDEX alike");
    let names: Vec<_> = listing
        .objects()
        .iter()
        .map(|object| (&*object.name, object.rows))
        .collect();
    assert_eq!(
        names,
        [
            ("customers", Some(3)),
            ("log", Some(0)),
            // Too many to count: guessed from their numbers.
            ("orders", Some(3_000)),
            ("tags", Some(2)),
            ("big_orders", None),
            ("broken", None),
            ("logged on orders", None),
            ("alike", None),
            ("orders_by_customer", None),
        ]
    );
    let Some(ObjectDetails::Trigger(logged)) = turso
        .tables()
        .object("main", "logged on orders", ObjectKind::Trigger)
        .unwrap()
    else {
        panic!("a trigger has a page");
    };
    assert_eq!(
        (&*logged.on, &*logged.trigger.when),
        ("orders", "AFTER DELETE, each row")
    );
    let catalog = turso.catalog().unwrap();
    let orders = catalog
        .tables()
        .iter()
        .find(|t| &*t.name.table == "orders")
        .unwrap();
    assert_eq!(orders.columns.len(), 5);
    let table = turso
        .tables()
        .whole_table("main", "orders")
        .unwrap()
        .unwrap();
    assert_eq!(table.details.indexes.len(), 3);
    assert_eq!(table.details.triggers.len(), 1);
    assert_eq!(table.details.about.rows, Some(3_000));
    assert!(
        turso
            .tables()
            .whole_table("main", "nope")
            .unwrap()
            .is_none()
    );
    let (columns, _) = turso
        .read_only_rows("SELECT code AS c, total + 1 FROM orders", 1)
        .unwrap();
    let origin = columns[0].from.unwrap();
    assert_eq!(columns[1].from, None);
    let found = turso.origins(&[origin]).unwrap();
    assert_eq!((&*found[0].1.table, &*found[0].2), ("orders", "code"));
}

#[test]
fn a_tables_rows_are_paged_and_counted() {
    let shop = shop();
    let turso = &shop.turso;
    let key = turso
        .tables()
        .whole_table("main", "orders")
        .unwrap()
        .unwrap()
        .key
        .unwrap();
    let query = TableQuery {
        schema: "main",
        table: "orders",
        columns: None,
        filters: &[],
        key: &key,
        members: &[],
        order: None,
    };
    let rows = turso.tables().table_rows(&query, 100, false).unwrap();
    assert_eq!(rows.first.rows(), 100);
    let page = turso
        .tables()
        .table_page(&query, None, 2_990, 2_990, 100)
        .unwrap();
    assert_eq!(page.rows(), 10);
    assert_eq!(turso.tables().count_table(&query).unwrap(), 3_000);
    // A long value is cut where it is kept.
    done(
        turso,
        "UPDATE orders SET code = hex(zeroblob(500000)) WHERE id = 1",
    );
    let page = turso.tables().table_page(&query, None, 0, 0, 1).unwrap();
    let Some(Cell::Text { text, cut }) = page.cell(0, 4) else {
        panic!("a text");
    };
    assert_eq!((text.len(), cut), (4_096, true));
}

fn statement(sql: &str) -> Statement {
    Statement {
        sql: sql.into(),
        note: None,
        seen: None,
    }
}

#[test]
fn edits_are_all_kept_or_none() {
    let shop = shop();
    let turso = &shop.turso;
    let good = statement("UPDATE orders SET total = 7 WHERE id = 1 AND total = 1.5");
    let apply = |more: &[&str]| {
        let mut all = vec![statement(&good.sql)];
        all.extend(more.iter().map(|sql| statement(sql)));
        turso.apply_edits(&all).unwrap()
    };
    assert_eq!(
        apply(&[
            "DELETE FROM orders WHERE id = 99999",
            "DELETE FROM orders WHERE id = 5"
        ]),
        Applied::Refused(Refusal::Stale { statement: 1 })
    );
    let Applied::Refused(Refusal::Server {
        statement, message, ..
    }) = apply(&["UPDATE orders SET total = -1 WHERE id = 2"])
    else {
        panic!("refused");
    };
    assert_eq!(
        (statement, &*message),
        (1, "CHECK constraint failed: not_less")
    );
    assert_eq!(one(turso, "SELECT total FROM orders WHERE id = 1"), "1.5");
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    // A table that undoes everything by itself.
    assert_eq!(
        apply(&["DELETE FROM orders WHERE id = 5"]),
        Applied::Done { rows: 2 }
    );
    assert_eq!(one(turso, "SELECT total FROM orders WHERE id = 1"), "7");
    turso.run("BEGIN").unwrap();
    assert_eq!(apply(&[]), Applied::Refused(Refusal::InTransaction));
    turso.run("ROLLBACK").unwrap();
}

#[test]
fn an_import_sets_aside_what_does_not_fit() {
    let shop = shop();
    let turso = &shop.turso;
    let columns = [
        (0, "id", "INTEGER"),
        (1, "customer_id", "INT"),
        (2, "total", "DECIMAL(10,2)"),
        (3, "placed_at", "DATETIME"),
        (4, "code", "TEXT"),
    ]
    .map(|(file, name, type_name)| import::Column {
        file,
        name,
        type_name,
    });
    let lines = [
        ["1", "2", "9.5", "2026-05-01", "x1"],
        ["4001", "1", "ten", "2026-05-01", "x2"],
        ["4002", "9", "1", "2026-05-01", "x3"],
        ["4003", "1", "-1", "2026-05-01", "x4"],
        ["4004", "", "1", "2026-05-01", "x5"],
        ["4005", "1", "1", "01/05/2026", "x6"],
        ["4006", "1", "1", "2026-05-01T10:00:00Z", "x7"],
        ["4006", "1", "1", "2026-05-01", "x8"],
        ["4007", "1", "1", "", "c2"],
    ];
    let run = |key: &[&str], commit, more: u32| {
        let plan = import::Plan {
            schema: "main",
            table: "orders",
            columns: &columns,
            create: false,
            key,
        };
        let line = |fields: &[&str], line| fields.iter().fold(Record::new(line), |r, f| r.with(f));
        let first = lines
            .iter()
            .zip(2..)
            .map(|(fields, at)| line(fields, at))
            .collect();
        let rest = (0..more)
            .map(|at| {
                line(
                    &[&(9_000 + at).to_string(), "1", "2", "", &format!("m{at}")],
                    11 + at,
                )
            })
            .collect();
        let mut batches = vec![Ok(rest), Ok(first)];
        turso
            .import(&plan, &mut || batches.pop(), &mut |_| true, commit)
            .unwrap()
    };
    let Imported::Done(report) = run(&["id"], false, 0) else {
        panic!("a report");
    };
    assert_eq!((report.inserted, report.updated, report.failed), (1, 1, 7));
    let codes: Vec<_> = report
        .rejected
        .iter()
        .map(|r| (r.line, &*r.code, r.column))
        .collect();
    assert_eq!(
        codes,
        [
            (3, "22P02", Some(2)),
            (7, "22007", Some(3)),
            (9, "23505", None),
            (4, "23503", None),
            (5, "23514", None),
            (6, "23502", Some(1)),
            (10, "23505", Some(4))
        ]
    );
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    let Imported::Done(report) = run(&["id"], true, 2_500) else {
        panic!("a report");
    };
    assert_eq!(
        (report.inserted, report.updated, report.failed),
        (2_501, 1, 7)
    );
    assert_eq!(one(turso, "SELECT total FROM orders WHERE id = 1"), "9.5");
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "5501");
    assert_eq!(turso.transaction(), Transaction::Idle);
}

#[test]
fn plans_are_told_and_a_timed_change_is_undone() {
    let shop = shop();
    let turso = &shop.turso;
    let plan = turso
        .explain("SELECT * FROM orders WHERE customer_id = 1", Explain::Plan)
        .unwrap();
    assert!(!plan.writes);
    assert_eq!(&*plan.steps[1].plain.does, "Look up orders");
    let plan = turso.explain("DELETE FROM orders", Explain::Run).unwrap();
    assert!(plan.writes && plan.execution_ms.is_some());
    assert_eq!(plan.steps[0].actual.and_then(|a| a.rows), Some(3_000.0));
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    turso.run("BEGIN").unwrap();
    assert!(turso.explain("DELETE FROM orders", Explain::Run).is_err());
    let plan = turso.explain("SELECT * FROM tags", Explain::Run).unwrap();
    assert_eq!(plan.steps[0].actual.and_then(|a| a.rows), Some(2.0));
    assert_eq!(turso.transaction(), Transaction::Open);
    turso.run("ROLLBACK").unwrap();
}

#[test]
fn rows_are_taken_out_whole_and_only_by_reading() {
    let shop = shop();
    let turso = &shop.turso;
    let mut parts = Vec::new();
    let read = turso
        .read_whole("SELECT id, code FROM orders", &mut |part| {
            parts.push(part.len());
            true
        })
        .unwrap();
    assert_eq!((read, parts.iter().sum::<usize>()), (3_000, 3_000));
    for sql in [
        "DELETE FROM orders",
        "WITH a AS (SELECT 1) DELETE FROM orders",
        "INSERT INTO log VALUES (1) RETURNING what",
    ] {
        assert!(turso.read_only_rows(sql, 1).is_err(), "{sql}");
        assert!(turso.read_whole(sql, &mut |_| true).is_err(), "{sql}");
    }
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    assert_eq!(one(turso, "SELECT count(*) FROM log"), "0");
}

fn reading() -> Reading {
    Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (
            Personal::Never,
            [MarkedColumn {
                schema: "main".into(),
                table: "customers".into(),
                column: "name".into(),
            }]
            .into_iter()
            .collect::<Marked>(),
        ),
    }
}

#[test]
fn the_ai_reads_and_nothing_else_with_a_token_that_changes_things() {
    let shop = shop();
    let turso = &shop.turso;
    let ai = AiTurso::open(&shop.io.handle, address(), Some(&full())).unwrap();
    let rows = ai
        .read("SELECT id, total FROM orders ORDER BY id", &reading())
        .unwrap();
    assert!(rows.more);
    assert_eq!(u32::try_from(rows.rows.len()), Ok(Limits::default().rows));
    assert_eq!(rows.rows[0][1].as_deref(), Some("1.5"));
    let before = one(turso, VERSION);
    for sql in [
        "DELETE FROM orders",
        "WITH a AS (SELECT 1) DELETE FROM orders",
        "INSERT INTO log VALUES (1) RETURNING what",
        "SELECT 1; DELETE FROM orders",
        "PRAGMA user_version = 5",
        "PRAGMA table_info(orders)",
        "DROP TABLE orders",
        "COMMIT",
        "ATTACH 'x' AS y",
        "EXPLAIN SELECT 1",
        "SELECT load_extension('x')",
        "SELECT name FROM customers",
        "SELECT * FROM customers",
        "SELECT count(*) FROM sqlite_sequence",
    ] {
        assert!(ai.read(sql, &reading()).is_err(), "{sql}");
        assert!(ai.plan(sql, &reading(), true).is_err(), "{sql}");
    }
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    assert_eq!(one(turso, "SELECT count(*) FROM log"), "0");
    assert_eq!(one(turso, VERSION), before);
    // Nothing is held open by a read that ended early.
    done(turso, "DELETE FROM tags");
    let plan = ai
        .plan("SELECT count(*) FROM orders", &reading(), true)
        .unwrap();
    assert!(plan.last().unwrap().starts_with("ran in "), "{plan:?}");
    assert!(plan.last().unwrap().ends_with(", 1 rows"), "{plan:?}");
}

#[test]
fn the_ai_reads_the_tables_it_was_checked_against_and_no_longer_than_it_may() {
    let shop = shop();
    let ai = AiTurso::open(&shop.io.handle, address(), Some(&full())).unwrap();
    assert!(!ai.is_old().unwrap());
    // Checked against a table, it would now read a view over names.
    shop.turso.run("DROP TABLE tags").unwrap();
    shop.turso
        .run("CREATE VIEW tags AS SELECT name AS tag, id AS order_id FROM customers")
        .unwrap();
    let error = ai.read("SELECT tag FROM tags", &reading()).unwrap_err();
    assert!(error.to_string().contains("tables changed"), "{error}");
    assert!(ai.is_old().unwrap());
    let ai = AiTurso::open(&shop.io.handle, address(), Some(&full())).unwrap();
    assert!(ai.read("SELECT tag FROM tags", &reading()).is_err());
    let short = Reading {
        limits: Limits {
            statement_timeout: Duration::from_millis(400),
            ..Limits::default()
        },
        ..reading()
    };
    let long = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                SELECT count(*) FROM n";
    let started = Instant::now();
    assert!(matches!(ai.read(long, &short), Err(Error::Refused(_))));
    assert!(ai.plan(long, &short, true).is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_drafted_write_changes_what_its_trial_did() {
    let shop = shop();
    let turso = &shop.turso;
    let write =
        |sql: &str, access, finish| turso.drafted_write(sql, access, Limits::default(), finish);
    let sql = "DELETE FROM orders WHERE id <= 10";
    let drafts = AiAccess::DraftWrites;
    assert!(write(sql, AiAccess::Read, Finish::Commit(None)).is_err());
    let planned = write(sql, drafts, Finish::PlanOnly).unwrap();
    assert_eq!(
        (&*planned.write.operation, &*planned.write.table),
        ("Delete", "orders")
    );
    assert!(!planned.write.plan.is_empty());
    assert_eq!(write(sql, drafts, Finish::Rollback).unwrap().rows, 10);
    let error = write(sql, drafts, Finish::Commit(Some(9))).unwrap_err();
    assert!(error.to_string().contains("nothing was kept"), "{error}");
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "3000");
    assert_eq!(
        write(sql, drafts, Finish::Commit(Some(10))).unwrap().rows,
        10
    );
    assert_eq!(one(turso, "SELECT count(*) FROM orders"), "2990");
    for sql in [
        "DROP TABLE orders",
        "SELECT 1",
        "DELETE FROM orders; DELETE FROM tags",
    ] {
        assert!(write(sql, drafts, Finish::Commit(None)).is_err(), "{sql}");
    }
    let broken = "INSERT INTO orders (customer_id, total) VALUES (1, -1)";
    let error = write(broken, drafts, Finish::Commit(None)).unwrap_err();
    assert!(error.to_string().contains("CHECK constraint"), "{error}");
    turso.run("BEGIN").unwrap();
    assert!(write(sql, drafts, Finish::PlanOnly).is_err());
    turso.run("ROLLBACK").unwrap();
}

/// A value inside a JSON column is a column of its own there too, cut
/// where it is kept.
#[test]
fn a_json_member_is_read_as_a_column() {
    use sequelizer_engine::json::Step;
    use sequelizer_engine::rows::Member;

    let shop = shop();
    let turso = &shop.turso;
    done(
        turso,
        "CREATE TABLE events (id INTEGER PRIMARY KEY, doc TEXT)",
    );
    done(
        turso,
        r#"INSERT INTO events VALUES (1, '{"city": "Lisbon"}'),
        (2, json_object('city', hex(zeroblob(4500)))), (3, 'not {json')"#,
    );
    let key = turso.tables().whole_table("main", "events").unwrap();
    let key = key.unwrap().key.unwrap();
    let query = TableQuery {
        schema: "main",
        table: "events",
        columns: None,
        filters: &[],
        key: &key,
        members: &[Member::of("doc", &[Step::Key("city".into())])],
        order: None,
    };
    let first = turso.tables().table_rows(&query, 1, false).unwrap();
    assert_eq!(&*first.columns[2].name, "doc.city");
    assert_eq!(cells(&first.first, 3)[0][2].as_deref(), Some("Lisbon"));
    let page = turso.tables().table_page(&query, None, 1, 1, 5).unwrap();
    // The server is the app's own tests' too.
    done(turso, "DROP TABLE events");
    assert!(matches!(
        page.cell(0, 2),
        Some(Cell::Text { cut: true, .. })
    ));
    assert_eq!(page.cell(1, 2), Some(Cell::Null));
}

/// What becomes of the answer to the next commit that crosses [`relay`].
#[derive(Clone, Copy, PartialEq)]
enum Lose {
    /// The line goes.
    Line,
    /// It never comes, and the line stays.
    Answer,
}

/// A way to the server that loses the answer to a commit once `lose` says.
fn relay(lose: Arc<Mutex<Option<Lose>>>) -> u16 {
    use std::io::{Read as _, Write as _};
    use std::net::{Shutdown, TcpListener, TcpStream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut server = TcpStream::connect(AT.trim_start_matches("http://")).unwrap();
            let (mut answers, mut back) =
                (server.try_clone().unwrap(), client.try_clone().unwrap());
            let lose = Arc::clone(&lose);
            let muted = Arc::new(AtomicBool::new(false));
            let hushed = Arc::clone(&muted);
            std::thread::spawn(move || {
                let mut bytes = vec![0; 1 << 16];
                while let Ok(n @ 1..) = client.read(&mut bytes) {
                    let commits = bytes[..n].windows(6).any(|w| w == b"COMMIT");
                    let way = if commits {
                        lose.lock().unwrap().take()
                    } else {
                        None
                    };
                    muted.fetch_or(way.is_some(), Ordering::SeqCst);
                    server.write_all(&bytes[..n]).unwrap();
                    if way == Some(Lose::Line) {
                        std::thread::sleep(Duration::from_millis(300));
                        break;
                    }
                }
                client.shutdown(Shutdown::Both).ok();
            });
            std::thread::spawn(move || {
                let mut bytes = vec![0; 1 << 16];
                while let Ok(n @ 1..) = answers.read(&mut bytes) {
                    if !hushed.load(Ordering::SeqCst) && back.write_all(&bytes[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

/// The server kept it, and nobody was told: that is what is said, never
/// that nothing was changed.
#[test]
fn a_commit_whose_answer_is_lost_is_not_called_failed() {
    let shop = shop();
    // The relay is to the script's server.
    if std::env::var_os("SEQUELIZER_TURSO_URL").is_some() {
        return;
    }
    let lose = Arc::new(Mutex::new(None));
    let near = format!("http://127.0.0.1:{}", relay(Arc::clone(&lose)));
    let address = Address::read(&near).unwrap();
    let far = Turso::open(&shop.io.handle, address, Some(&full())).unwrap();
    far.catalog().unwrap();
    let unknown = |error: Error| assert!(matches!(error, Error::Unanswered(_)), "{error:?}");
    let left = || one(&shop.turso, "SELECT count(*) FROM orders");

    *lose.lock().unwrap() = Some(Lose::Line);
    let edit = statement("DELETE FROM orders WHERE id = 5");
    unknown(far.apply_edits(&[edit]).unwrap_err());
    assert_eq!(left(), "2999");

    let write = |sql: &str| {
        let limits = Limits {
            statement_timeout: Duration::from_secs(1),
            ..Limits::default()
        };
        far.drafted_write(sql, AiAccess::DraftWrites, limits, Finish::Commit(None))
    };
    for (at, lost) in [Lose::Line, Lose::Answer].into_iter().enumerate() {
        *lose.lock().unwrap() = Some(lost);
        unknown(write(&format!("DELETE FROM orders WHERE id = {}", at + 6)).unwrap_err());
    }
    assert_eq!(left(), "2997");
}
