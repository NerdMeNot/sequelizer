//! The AI's session, drafted writes, plans, imports and whole reads, on a
//! real server.

use std::time::{Duration, Instant};

use crate::common::{Shop, options};
use sequelizer_engine::import::{Column, Imported, Parser, Plan, Record};
use sequelizer_engine::plan::{Explain, PlanKind};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, Marked, MarkedColumn, Personal};
use sequelizer_mysql::{AiMySql, Finish, Reading};

const MADE: &str = "CREATE TABLE customers (id INT PRIMARY KEY AUTO_INCREMENT, email VARCHAR(50)
       COMMENT 'mail [pii]', city VARCHAR(50));
     CREATE TABLE orders (id INT PRIMARY KEY AUTO_INCREMENT, customer_id INT NOT NULL,
       total DECIMAL(10,2), placed DATETIME, KEY (customer_id),
       FOREIGN KEY (customer_id) REFERENCES customers (id));
     CREATE TABLE old (id INT PRIMARY KEY) ENGINE = MyISAM;
     CREATE VIEW people AS SELECT id, email FROM customers;
     CREATE FUNCTION twice(a INT) RETURNS INT DETERMINISTIC RETURN a * 2;
     INSERT INTO customers (email, city) VALUES ('ada@x', 'Oslo'), ('bo@x', 'Rome');
     INSERT INTO orders (customer_id, total, placed) WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL
       SELECT i + 1 FROM n WHERE i < 900) SELECT 1 + i % 2, i, '2026-01-01' + INTERVAL i HOUR FROM n;
     ANALYZE TABLE orders, customers";

fn ai(shop: &Shop) -> AiMySql {
    AiMySql::connect(shop.io.handle(), &options(&shop.name)).unwrap()
}

fn reading() -> Reading {
    Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (Personal::Never, Marked::default()),
    }
}

#[test]
fn the_ai_reads_and_nothing_else() {
    let shop = Shop::with(MADE);
    let ai = ai(&shop);
    let read = |sql: &str| ai.read(sql, &reading()).map_err(|e| e.to_string());
    let few = Reading {
        limits: Limits {
            rows: 100,
            ..Limits::default()
        },
        ..reading()
    };
    let rows = ai
        .read("SELECT id, total FROM orders ORDER BY id", &few)
        .unwrap();
    assert_eq!(rows.rows.len(), 100);
    assert_eq!(&*rows.columns, ["id".into(), "total".into()]);
    assert!(rows.more);
    assert_eq!(rows.rows[0][1].as_deref(), Some("1.00"));
    let grouped = read("SELECT c.city, SUM(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id GROUP BY 1").unwrap();
    assert_eq!((grouped.rows.len(), grouped.more), (2, false));
    for sql in [
        "SELECT email FROM customers",
        "SELECT * FROM people",
        "SELECT twice(id) FROM orders",
        "SELECT * FROM mysql.user",
        "DELETE FROM orders",
        "SELECT sleep(1)",
    ] {
        assert!(read(sql).is_err(), "{sql}");
    }
    let marked: Marked = [MarkedColumn {
        schema: "main".into(),
        table: "customers".into(),
        column: "city".into(),
    }]
    .into_iter()
    .collect();
    let marked = Reading {
        personal: (Personal::Redacted, marked),
        ..reading()
    };
    assert!(ai.read("SELECT city FROM customers", &marked).is_err());
    let suggest = Reading {
        access: AiAccess::SuggestOnly,
        ..reading()
    };
    assert!(ai.read("SELECT 1", &suggest).is_err());
    let mistake = read("SELECT nope FROM orders").unwrap_err();
    assert!(mistake.contains("nope"), "{mistake}");

    let short = Reading {
        limits: Limits {
            statement_timeout: Duration::from_millis(300),
            ..Limits::default()
        },
        ..reading()
    };
    let started = Instant::now();
    let slow = "SELECT COUNT(*) FROM orders a, orders b, orders c, orders d WHERE a.total + b.total > c.total + d.total";
    assert!(ai.read(slow, &short).is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(read("SELECT 1").is_ok());

    let plan = ai
        .plan(
            "SELECT * FROM orders WHERE customer_id = 2",
            &reading(),
            false,
        )
        .unwrap();
    assert!(plan.concat().contains("orders"), "{plan:?}");
    let plan = ai
        .plan("SELECT COUNT(*) FROM orders", &reading(), true)
        .unwrap();
    assert!(plan.concat().contains("took"), "{plan:?}");
}

#[test]
fn a_drafted_write_is_tried_then_kept_as_it_was_tried() {
    let shop = Shop::with(MADE);
    let write = |sql: &str, finish| {
        shop.server
            .drafted_write(sql, AiAccess::DraftWrites, Limits::default(), finish)
            .map_err(|e| e.to_string())
    };
    let sql = "UPDATE orders SET total = 0 WHERE id <= 10";
    let planned = write(sql, Finish::PlanOnly).unwrap();
    assert_eq!(
        (&*planned.write.operation, &*planned.write.table),
        ("Update", "main.orders")
    );
    assert!(planned.write.estimate.unwrap() >= 5, "{planned:?}");
    assert_eq!(write(sql, Finish::Rollback).unwrap().rows, 10);
    let count = || {
        shop.rows("SELECT COUNT(*) FROM orders WHERE total = 0")[0][0]
            .clone()
            .unwrap()
    };
    assert_eq!(count(), "0");
    assert!(
        write(sql, Finish::Commit(Some(9)))
            .unwrap_err()
            .contains("not the 9")
    );
    assert_eq!(count(), "0");
    assert_eq!(write(sql, Finish::Commit(Some(10))).unwrap().rows, 10);
    assert_eq!(count(), "10");
    let insert = "INSERT INTO customers (email) VALUES ('c@x'), ('d@x')";
    assert_eq!(write(insert, Finish::Rollback).unwrap().rows, 2);
    for sql in [
        "DROP TABLE orders",
        "TRUNCATE orders",
        "UPDATE orders SET total = twice(id)",
        "INSERT INTO old VALUES (1)",
        "DELETE FROM mysql.user",
        "UPDATE orders SET total = 1; DELETE FROM orders",
        "SELECT 1",
    ] {
        assert!(write(sql, Finish::Commit(None)).is_err(), "{sql}");
    }
    let refused =
        shop.server
            .drafted_write(sql, AiAccess::Read, Limits::default(), Finish::PlanOnly);
    assert!(refused.is_err());
}

#[test]
fn plans_say_what_is_read_and_a_change_is_undone() {
    let shop = Shop::with(MADE);
    let sql = "SELECT c.city, SUM(o.total) AS t FROM orders o JOIN customers c ON c.id = o.customer_id \
               GROUP BY 1 ORDER BY t DESC";
    let plan = shop.server.explain(sql, Explain::Plan).unwrap();
    assert!(
        plan.steps.len() > 3 && plan.kind == PlanKind::Estimated,
        "{plan:#?}"
    );
    assert!(
        plan.steps.iter().any(|s| s.plain.does.contains(" o")),
        "{plan:#?}"
    );
    let ran = shop.server.explain(sql, Explain::Run).unwrap();
    assert!(ran.execution_ms.unwrap() > 0.0, "{ran:#?}");
    assert!(
        ran.steps
            .iter()
            .any(|s| s.actual.is_some_and(|a| a.all_rows() > Some(800.0))),
        "{ran:#?}"
    );
    let change = "DELETE FROM orders WHERE total > 5";
    let plan = shop.server.explain(change, Explain::Plan).unwrap();
    assert!(plan.writes && plan.reach().is_some(), "{plan:#?}");
    let ran = shop.server.explain(change, Explain::Run).unwrap();
    assert!((ran.steps[0].actual.unwrap().rows.unwrap() - 895.0).abs() < 0.5);
    assert_eq!(
        shop.rows("SELECT COUNT(*) FROM orders")[0][0].as_deref(),
        Some("900")
    );
    assert!(
        shop.server
            .explain("INSERT INTO old VALUES (1)", Explain::Run)
            .is_err()
    );
    assert!(
        shop.server
            .explain("TRUNCATE orders", Explain::Run)
            .is_err()
    );
    let wrong = shop
        .server
        .explain("SELECT nope FROM orders", Explain::Plan)
        .unwrap_err();
    assert_eq!(wrong.at(), Some(7), "{wrong}");
}

#[test]
fn a_query_is_read_whole_a_part_at_a_time() {
    let shop = Shop::with(MADE);
    let (mut rows, mut parts) = (0, 0);
    let sql = "SELECT a.id, repeat('x', 5000) FROM orders a";
    let all = shop.server.read_whole(sql, &mut |part| {
        assert!(
            part.rows()
                .all(|row| row[1].is_some_and(|v| v.len() == 5000))
        );
        rows += part.len();
        parts += 1;
        true
    });
    assert_eq!((all.unwrap(), rows), (900, 900));
    assert!(parts > 5);
    shop.server.read_whole(sql, &mut |_| false).unwrap();
    assert_eq!(shop.rows("SELECT 1").len(), 1);
}

fn records(csv: &str) -> Vec<Record> {
    let mut records = Vec::new();
    let mut each = |record: &Record| records.push(record.clone());
    let mut parser = Parser::new(',');
    parser.feed(csv.as_bytes(), &mut each).unwrap();
    parser.finish(&mut each).unwrap();
    // The first names the columns.
    records.remove(0);
    records
}

fn import(shop: &Shop, plan: &Plan<'_>, csv: &str, commit: bool) -> Imported {
    let mut once = Some(records(csv));
    shop.server
        .import(plan, &mut || once.take().map(Ok), &mut |_| true, commit)
        .unwrap()
}

const fn column<'a>(file: usize, name: &'a str, type_name: &'a str) -> Column<'a> {
    Column {
        file,
        name,
        type_name,
    }
}

#[test]
fn a_file_goes_in_but_for_its_bad_rows() {
    let shop = Shop::with(MADE);
    let columns = [
        column(0, "id", "int"),
        column(1, "customer_id", "int"),
        column(2, "total", "decimal(10,2)"),
        column(3, "placed", "datetime"),
    ];
    let plan = Plan {
        schema: "main",
        table: "orders",
        columns: &columns,
        create: false,
        key: &["id"],
    };
    let csv = "id,customer_id,total,placed\n1,1,5,2026-01-01\n2000,1,6.5,2026-01-01T10:00:00Z\n\
               2001,99,1,2026-01-01\n2002,1,much,2026-01-01\n2003,1,1,2026-02-31\n2000,1,1,2026-01-01\n\
               2004,,1,2026-01-01\n2005,2,1,\n2006,2,99999999999,\n";
    for commit in [false, true] {
        let Imported::Done(report) = import(&shop, &plan, csv, commit) else {
            panic!("done")
        };
        assert_eq!(
            (report.inserted, report.updated, report.failed),
            (2, 1, 6),
            "{report:#?}"
        );
        let of = |line: u32| {
            let one = report.rejected.iter().find(|r| r.line == line).unwrap();
            (one.code.to_string(), one.column)
        };
        assert_eq!(of(4).0, "23503");
        assert_eq!(of(5), ("22P02".into(), Some(2)));
        assert_eq!(of(6), ("22007".into(), Some(3)));
        assert_eq!(of(7).0, "23505");
        assert_eq!(of(8), ("23502".into(), None));
        assert_eq!(of(10), ("22P02".into(), Some(2)));
        let now = shop.rows("SELECT COUNT(*), MIN(total) FROM orders WHERE id IN (1, 2000, 2005)");
        assert_eq!(now[0][0].as_deref(), Some(if commit { "3" } else { "1" }));
    }

    let columns = [
        column(0, "n", "INT"),
        column(1, "said", "TEXT"),
        column(2, "at", "DATETIME(6)"),
    ];
    let made = Plan {
        schema: "main",
        table: "made",
        columns: &columns,
        create: true,
        key: &[],
    };
    let csv = "n,said,at\n1,it's é,2026-01-01 10:00:00\n2,,2026-01-01\n";
    let there = "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = 'made'";
    assert!(matches!(
        import(&shop, &made, csv, false),
        Imported::Done(_)
    ));
    assert_eq!(shop.rows(there)[0][0].as_deref(), Some("0"));
    let mut once = Some(records(csv));
    let stopped = shop
        .server
        .import(&made, &mut || once.take().map(Ok), &mut |_| false, true);
    assert_eq!(stopped.unwrap(), Imported::Stopped);
    assert_eq!(shop.rows(there)[0][0].as_deref(), Some("0"));
    assert!(matches!(import(&shop, &made, csv, true), Imported::Done(_)));
    assert_eq!(
        shop.rows("SELECT said FROM made ORDER BY n")[0][0].as_deref(),
        Some("it's é")
    );
    shop.run("BEGIN");
    assert_eq!(import(&shop, &plan, csv, true), Imported::InTransaction);
}
