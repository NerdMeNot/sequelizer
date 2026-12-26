//! What the AI's session may do, and what it may not.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

use std::time::{Duration, Instant};

use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, Marked, MarkedColumn, Personal};
use sequelizer_sqlite::drafted::Finish;
use sequelizer_sqlite::{AiSqlite, Reading, Sqlite};

struct Made(std::path::PathBuf, Sqlite, AiSqlite);

impl Drop for Made {
    fn drop(&mut self) {
        // Left behind, it is in the temporary folder.
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn shop(name: &str) -> Made {
    let folder = std::env::temp_dir().join(format!("sqz-sqlite-ai-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("shop.db");
    let file = Sqlite::open(&path.to_string_lossy(), true).unwrap();
    for sql in [
        "CREATE TABLE people (id INTEGER PRIMARY KEY, email TEXT, city TEXT)",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, person INT REFERENCES people, total REAL)",
        "CREATE TABLE log (what TEXT)",
        "CREATE VIEW mails AS SELECT id, email AS m FROM people",
        "CREATE VIRTUAL TABLE docs USING fts5(body)",
        "INSERT INTO people VALUES (1, 'ada@example.com', 'London'), (2, 'bo@example.com', 'Oslo')",
        "INSERT INTO orders VALUES (1, 1, 10), (2, 1, 20), (3, 2, 5)",
        "INSERT INTO docs VALUES ('a red bicycle')",
        "CREATE TRIGGER logged AFTER DELETE ON orders BEGIN INSERT INTO log VALUES (old.id); END",
        "ANALYZE",
    ] {
        file.run(sql).unwrap();
    }
    let ai = AiSqlite::open(&path.to_string_lossy()).unwrap();
    Made(folder, file, ai)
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
                table: "people".into(),
                column: "email".into(),
            }]
            .into_iter()
            .collect::<Marked>(),
        ),
    }
}

fn refusal(made: &Made, sql: &str, reading: &Reading) -> String {
    made.2
        .read(sql, reading)
        .map(|rows| panic!("{sql} ran: {:?}", rows.rows))
        .unwrap_err()
        .to_string()
}

#[test]
fn it_reads_the_files_tables() {
    let made = shop("reads");
    let read = |sql: &str| made.2.read(sql, &reading()).unwrap();
    let rows = read(
        "SELECT city, sum(total) FROM orders o JOIN people p ON p.id = o.person GROUP BY 1 ORDER BY 2 DESC",
    );
    assert_eq!(
        rows.rows[0],
        ["London".into(), "30.0".into()].map(Some).into()
    );
    assert_eq!(
        read("SELECT rowid FROM docs WHERE docs MATCH 'bicycle'")
            .rows
            .len(),
        1
    );
    assert_eq!(read("SELECT value FROM json_each('[1,2]')").rows.len(), 2);
    assert_eq!(read("SELECT count(*) FROM people").rows.len(), 1);
    let limited = Reading {
        limits: Limits::default().with_rows(2),
        ..reading()
    };
    let rows = made.2.read("SELECT * FROM orders", &limited).unwrap();
    assert!(rows.more && rows.rows.len() == 2);
    // What people change is seen by the next read.
    made.1.run("INSERT INTO orders VALUES (4, 1, 1)").unwrap();
    assert_eq!(read("SELECT id FROM orders").rows.len(), 4);
    let plan = made
        .2
        .plan("SELECT * FROM orders WHERE id = 1", &reading(), true)
        .unwrap();
    assert!(
        plan[0].contains("SEARCH orders") && plan[1].contains("1 rows"),
        "{plan:?}"
    );
}

#[test]
fn it_changes_nothing_and_reaches_no_other_file() {
    let made = shop("holds");
    for sql in [
        "DELETE FROM orders",
        "WITH a AS (SELECT 1) DELETE FROM orders RETURNING id",
        "INSERT INTO log VALUES ('x') RETURNING what",
        "ATTACH 'other.db' AS other",
        "PRAGMA query_only = 0",
        "SELECT * FROM pragma_database_list",
        "SELECT * FROM pragma_table_list",
        "SELECT load_extension('x')",
        "CREATE TEMP TABLE t AS SELECT 1",
        "VACUUM INTO 'copy.db'",
        "COMMIT",
        "SELECT 1; SELECT 2",
        "SELECT * FROM dbstat",
        "SELECT * FROM sqlite_stat1",
        "SELECT * FROM docs_content",
        "SELECT * FROM gone",
        "EXPLAIN SELECT 1",
    ] {
        refusal(&made, sql, &reading());
    }
    assert_eq!(
        made.2
            .read("SELECT id FROM orders", &reading())
            .unwrap()
            .rows
            .len(),
        3
    );
    assert!(!made.0.join("copy.db").exists());
}

#[test]
fn personal_columns_are_kept_back_wherever_they_are_read() {
    let made = shop("personal");
    for sql in [
        "SELECT * FROM people",
        "SELECT EMAIL FROM People",
        "SELECT city FROM people WHERE email LIKE 'a%'",
        "SELECT city FROM people ORDER BY email",
        "SELECT m FROM mails",
        "SELECT (SELECT max(email) FROM people)",
        "WITH p AS (SELECT * FROM people) SELECT count(email) FROM p",
    ] {
        assert!(
            refusal(&made, sql, &reading()).contains("personal"),
            "{sql}"
        );
        assert!(made.2.plan(sql, &reading(), false).is_err(), "{sql}");
    }
    let sent = Reading {
        personal: (Personal::Sent, reading().personal.1),
        ..reading()
    };
    assert_eq!(
        made.2
            .read("SELECT email FROM people", &sent)
            .unwrap()
            .rows
            .len(),
        2
    );
}

#[test]
fn it_stays_inside_what_it_may_read() {
    let made = shop("scope");
    let scoped = Reading {
        scope: AiScope::parse("main.orders, main.mails").unwrap(),
        ..reading()
    };
    assert!(made.2.read("SELECT count(*) FROM orders", &scoped).is_ok());
    for sql in [
        "SELECT city FROM people",
        "SELECT id FROM mails",
        "SELECT total FROM orders WHERE person IN (SELECT id FROM people)",
        "SELECT sql FROM sqlite_schema",
    ] {
        assert!(refusal(&made, sql, &scoped).contains("outside"), "{sql}");
    }
    let none = Reading {
        access: AiAccess::SuggestOnly,
        ..reading()
    };
    assert!(refusal(&made, "SELECT 1", &none).contains("does not let"));
}

#[test]
fn a_read_ends_in_time() {
    let made = shop("time");
    let short = Reading {
        limits: Limits {
            statement_timeout: Duration::from_millis(100),
            ..Limits::default()
        },
        ..reading()
    };
    let started = Instant::now();
    let endless =
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT max(i) FROM n";
    assert!(refusal(&made, endless, &short).contains("stopped"));
    assert!(started.elapsed() < Duration::from_secs(5));
    refusal(
        &made,
        "SELECT length(zeroblob(900000000) || 'x')",
        &reading(),
    );
    assert!(made.2.read("SELECT 1", &short).is_ok());
}

#[test]
fn a_drafted_write_waits_for_its_approval() {
    let made = shop("drafted");
    let write = |sql: &str, finish| {
        made.1
            .drafted_write(sql, AiAccess::DraftWrites, Limits::default(), finish)
    };
    let count = || {
        made.2
            .read("SELECT id FROM orders", &reading())
            .unwrap()
            .rows
            .len()
    };
    let sql = "DELETE FROM orders WHERE person = 1;";
    let planned = write(sql, Finish::PlanOnly).unwrap();
    assert_eq!((&*planned.write.operation, planned.rows), ("Delete", 0));
    assert!(planned.write.table.contains("orders"));
    assert_eq!(write(sql, Finish::Rollback).unwrap().rows, 2);
    assert_eq!(count(), 3);
    assert!(write(sql, Finish::Commit(Some(1))).is_err());
    assert_eq!(count(), 3);
    assert_eq!(write(sql, Finish::Commit(Some(2))).unwrap().rows, 2);
    assert_eq!(count(), 1);
    let upsert = "INSERT INTO orders VALUES (3, 2, 7) ON CONFLICT (id) DO UPDATE SET total = 7";
    let upsert = write(upsert, Finish::Rollback).unwrap();
    assert_eq!((&*upsert.write.operation, upsert.rows), ("Insert", 1));
    for sql in [
        "DROP TABLE orders",
        "SELECT 1",
        "PRAGMA user_version = 3",
        "ALTER TABLE orders ADD COLUMN x",
        "DELETE FROM sqlite_schema",
        "DELETE FROM orders; DELETE FROM people",
        "ATTACH 'x.db' AS x",
    ] {
        assert!(write(sql, Finish::Commit(None)).is_err(), "{sql}");
    }
    let suggest = made
        .1
        .drafted_write(sql, AiAccess::Read, Limits::default(), Finish::PlanOnly);
    assert!(suggest.is_err());
    made.1.run("BEGIN").unwrap();
    assert!(
        write(sql, Finish::PlanOnly)
            .unwrap_err()
            .to_string()
            .contains("transaction")
    );
}
