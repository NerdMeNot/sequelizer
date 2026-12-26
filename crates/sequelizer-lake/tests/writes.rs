//! What goes in and out of a lake: imports, writes the AI drafted, and
//! whole results.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{Folder, open, shop};
use sequelizer_engine::import::{Imported, Progress, Record, Report};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, Transaction};
use sequelizer_lake::drafted::Finish;
use sequelizer_lake::import::{Column, Plan};
use sequelizer_lake::{Address, Catalog, Lake, Opening, Ran, Storage};

fn count(lake: &Lake, table: &str) -> u64 {
    match lake.run(&format!("SELECT * FROM {table}")).unwrap() {
        Ran::Rows(mut rows) => rows.count().unwrap(),
        Ran::Done { .. } => panic!("rows"),
    }
}

fn record(line: u32, fields: &[&str]) -> Record {
    fields
        .iter()
        .fold(Record::new(line), |record, field| record.with(field))
}

const CUSTOMERS: [Column<'_>; 2] = [
    Column {
        file: 1,
        name: "id",
        type_name: "INTEGER",
    },
    Column {
        file: 0,
        name: "name",
        type_name: "VARCHAR",
    },
];

fn import(lake: &Lake, plan: &Plan<'_>, records: Vec<Record>, commit: bool) -> Report {
    let mut batches = records.into_iter().map(|record| Ok(vec![record]));
    let done = lake
        .import(plan, &mut || batches.next(), &mut |_| true, commit)
        .unwrap();
    match done {
        Imported::Done(report) => report,
        other => panic!("{}", format!("{other:?}").split('é').next_back().unwrap()),
    }
}

#[test]
fn an_import_puts_in_what_fits_and_says_what_did_not() {
    let folder = shop();
    let lake = open(&folder);
    let plan = Plan {
        schema: "sales",
        table: "customers",
        columns: &CUSTOMERS,
        create: false,
        key: &[],
    };
    let records = || {
        vec![
            record(2, &["O'Hara", "1000"]),
            record(3, &["No number", "12x"]),
            record(4, &["No id", ""]),
            record(5, &["", "1001"]),
            record(6, &["Late", "never"]),
        ]
    };
    let checked = import(&lake, &plan, records(), false);
    assert_eq!((checked.inserted, checked.failed), (2, 3));
    assert_eq!(
        count(&lake, "sales.customers"),
        100,
        "a check keeps nothing"
    );

    let report = import(&lake, &plan, records(), true);
    assert_eq!(report, checked);
    assert_eq!(report.runs, [(3, 4), (6, 6)]);
    assert!(report.rejects(4) && !report.rejects(5));
    let why: Vec<(u32, Option<usize>, &str)> = report
        .rejected
        .iter()
        .map(|r| (r.line, r.column, &*r.message))
        .collect();
    assert_eq!(
        why,
        [
            (3, Some(0), "\"12x\" can't be read as INTEGER"),
            (4, Some(0), "the column takes no empty value"),
            (6, Some(0), "\"never\" can't be read as INTEGER"),
        ]
    );
    assert_eq!(count(&lake, "sales.customers"), 102);
    assert_eq!(count(&lake, "sales.customers WHERE name IS NULL"), 1);
}

#[test]
fn an_import_makes_its_table_and_can_be_stopped() {
    let folder = shop();
    let lake = open(&folder);
    let plan = Plan {
        schema: "sales",
        table: "new people",
        columns: &CUSTOMERS,
        create: true,
        key: &[],
    };
    let mut batches = [Ok(vec![record(2, &["Ann", "1"])])].into_iter();
    let stopped = lake
        .import(
            &plan,
            &mut || batches.next(),
            &mut |step| !matches!(step, Progress::Tried { done, of } if done == of),
            true,
        )
        .unwrap();
    assert_eq!(stopped, Imported::Stopped);
    assert!(lake.table("sales", "new people").unwrap().is_none());
    import(&lake, &plan, vec![record(2, &["Ann", "1"])], true);
    assert_eq!(count(&lake, "sales.\"new people\""), 1);

    let unreadable = lake
        .import(
            &plan,
            &mut || Some(Err("not text".into())),
            &mut |_| true,
            true,
        )
        .unwrap();
    assert_eq!(unreadable, Imported::Unreadable("not text".into()));
    lake.run("BEGIN").unwrap();
    let inside = lake.import(&plan, &mut || None, &mut |_| true, true);
    assert_eq!(inside.unwrap(), Imported::InTransaction);
}

#[test]
fn a_drafted_write_is_tried_then_kept_only_as_it_was_tried() {
    let folder = shop();
    let lake = open(&folder);
    let write = |sql: &str, finish| {
        lake.drafted_write(sql, AiAccess::DraftWrites, Limits::default(), finish)
    };
    let sql = "UPDATE sales.orders SET status = 'void' WHERE id < 10;";
    let planned = write(sql, Finish::PlanOnly).unwrap();
    assert_eq!(
        (&*planned.write.operation, &*planned.write.table),
        ("Update", "orders")
    );
    assert_eq!(write(sql, Finish::Rollback).unwrap().rows, 10);
    assert_eq!(count(&lake, "sales.orders WHERE status = 'void'"), 0);
    let moved = write(sql, Finish::Commit(Some(9))).unwrap_err();
    assert!(moved.to_string().contains("change 10 rows, not the 9"));
    assert_eq!(count(&lake, "sales.orders WHERE status = 'void'"), 0);
    assert_eq!(write(sql, Finish::Commit(Some(10))).unwrap().rows, 10);
    assert_eq!(count(&lake, "sales.orders WHERE status = 'void'"), 10);
    assert_eq!(lake.transaction(), Transaction::Idle);
    for (sql, operation) in [
        ("DELETE FROM sales.orders WHERE id = 1", "Delete"),
        ("INSERT INTO sales.customers VALUES (1, 'a', 'b')", "Insert"),
        (
            "MERGE INTO sales.customers t USING (SELECT 1 AS id) s ON t.id = s.id \
             WHEN MATCHED THEN DELETE",
            "Merge",
        ),
    ] {
        let write = write(sql, Finish::PlanOnly).unwrap().write;
        assert_eq!(&*write.operation, operation);
    }
}

#[test]
fn only_one_write_to_the_lake_can_be_approved() {
    let folder = shop();
    let lake = open(&folder);
    let file = folder.path().join("in.csv");
    std::fs::write(&file, "id,name,email\n1,a,b\n").unwrap();
    let from_file = format!(
        "INSERT INTO sales.customers SELECT * FROM read_csv('{}')",
        file.display()
    );
    for sql in [
        "SELECT 1",
        "DROP TABLE sales.orders",
        "CREATE TABLE sales.more AS SELECT 1 AS a",
        "DELETE FROM sales.orders; DROP TABLE sales.orders",
        "DROP TABLE sales.orders; DELETE FROM sales.customers",
        &from_file,
    ] {
        let refused = lake.drafted_write(
            sql,
            AiAccess::DraftWrites,
            Limits::default(),
            Finish::Commit(None),
        );
        assert!(refused.is_err(), "{sql}");
    }
    assert_eq!(count(&lake, "sales.orders"), 10_000);
    assert_eq!(count(&lake, "sales.customers"), 100);
    let delete = "DELETE FROM sales.customers";
    let low = lake.drafted_write(delete, AiAccess::Read, Limits::default(), Finish::Rollback);
    assert!(low.is_err());
    lake.run("BEGIN").unwrap();
    let inside = lake.drafted_write(
        delete,
        AiAccess::DraftWrites,
        Limits::default(),
        Finish::Rollback,
    );
    assert!(inside.unwrap_err().to_string().contains("transaction open"));
}

#[test]
fn a_whole_read_cuts_nothing_and_leaves_the_open_rows_be() {
    let folder = shop();
    let lake = open(&folder);
    let Ran::Rows(mut open_rows) = lake.run("FROM sales.orders ORDER BY id").unwrap() else {
        panic!("rows");
    };
    open_rows.fetch(0, 10).unwrap();
    let sql = "SELECT id, repeat('x', 100000) AS long, nullif(id, 1) FROM sales.orders \
               WHERE id < 3 ORDER BY id";
    let mut rows = Vec::new();
    let total = lake
        .read_whole(sql, &mut |part| {
            for row in part.rows() {
                rows.push((
                    row[0].map(str::to_owned),
                    row[1].map(str::len),
                    row[2].is_none(),
                ));
            }
            true
        })
        .unwrap();
    assert_eq!(total, 3);
    assert_eq!(rows[1], (Some("1".to_owned()), Some(100_000), true));
    let mut taken = 0;
    lake.read_whole("FROM sales.orders", &mut |_| {
        taken += 1;
        false
    })
    .unwrap();
    assert_eq!(taken, 1, "nobody wants more");
    assert!(
        lake.read_whole("DELETE FROM sales.orders", &mut |_| true)
            .is_err()
    );
    assert!(open_rows.pause());
    assert_eq!(open_rows.fetch(9_000, 5).unwrap().rows(), 5);
}

/// A long value of a query is found again by how it starts, whatever the
/// query ends in and whatever its type.
#[test]
fn a_long_value_is_found_by_its_start() {
    let folder = shop();
    let lake = open(&folder);
    let sql = "SELECT id, {'it''s': repeat('é', 3000), 'n': id} AS said \
               FROM sales.orders WHERE id < 5 -- a few";
    let first = lake.read_only_rows(sql, 1).unwrap().1;
    let held = match first.cell(0, 1) {
        Some(sequelizer_engine::result::Cell::Text { text, cut: true }) => text.to_owned(),
        other => panic!("{}", format!("{other:?}").split('é').next_back().unwrap()),
    };
    assert!(held.len() > 4_000);
    let again = sequelizer_sql::rows_starting(sequelizer_sql::Dialect::DuckDb, sql, 2, 1, &held);
    let mut ends = Vec::new();
    lake.read_whole(&again, &mut |part| {
        ends.extend(part.rows().map(|row| {
            let whole = row[1].unwrap();
            assert!(whole.starts_with(&held));
            whole.ends_with(&format!("'n': {}}}", row[0].unwrap()))
        }));
        true
    })
    .unwrap();
    assert_eq!(ends, [true; 5]);
}

#[test]
fn a_lake_listed_in_sqlite_does_the_same() {
    let folder = Folder::new();
    let path = folder.path().join("shop.sqlite").display().to_string();
    let duck = duckdb::Connection::open_in_memory().unwrap();
    duck.execute_batch(&format!(
        "ATTACH 'ducklake:sqlite:{path}' AS shop (DATA_PATH '{}/files/'); USE shop;
         CREATE TABLE people (id INTEGER, name VARCHAR);
         INSERT INTO people SELECT i, 'p' || i FROM range(2000) t(i);",
        folder.path().display()
    ))
    .unwrap();
    drop(duck);
    let lake = Lake::open(
        &Address {
            catalog: Catalog::Sqlite { path: &path },
            storage: Storage::Plain,
        },
        Opening::default(),
    )
    .unwrap();
    assert_eq!(lake.alias(), "shop");
    assert_eq!(lake.catalog().unwrap().tables().len(), 1);
    assert_eq!(lake.arrival().unwrap().tables, 1);
    assert!(lake.table("main", "people").unwrap().is_some());
    assert!(lake.files("main", "people").unwrap().count > 0);
    assert_ne!(lake.snapshots(None, None, 10).unwrap(), []);
    lake.run("DELETE FROM people WHERE id = 1").unwrap();
    assert_eq!(count(&lake, "people"), 1_999);
}
