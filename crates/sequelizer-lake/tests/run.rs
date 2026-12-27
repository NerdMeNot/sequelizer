//! Opening a lake and running statements on it.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{Folder, open, shop};
use sequelizer_engine::result::Cell;
use sequelizer_engine::{ConnectProblem, Transaction};
use sequelizer_lake::{Address, Catalog, Lake, OpenRows, Opening, Ran, Storage};

fn rows<'c>(lake: &'c Lake, sql: &str) -> OpenRows<'c> {
    match lake.run(sql).unwrap() {
        Ran::Rows(rows) => *rows,
        Ran::Done { .. } => panic!("rows"),
    }
}

fn text(page: &sequelizer_engine::result::Page, row: usize, column: usize) -> Option<String> {
    match page.cell(row, column)? {
        Cell::Text { text, .. } => Some(text.to_owned()),
        Cell::Null => None,
    }
}

#[test]
fn rows_come_a_page_at_a_time_and_backwards_too() {
    let folder = shop();
    let lake = open(&folder);
    let mut orders = rows(
        &lake,
        "SELECT * FROM sales.orders ORDER BY id -- newest last",
    );
    let names: Vec<&str> = orders.columns().iter().map(|c| &*c.name).collect();
    assert_eq!(
        names,
        ["id", "customer_id", "status", "total", "placed_at", "tags"]
    );
    assert_eq!(&*orders.columns()[3].type_name, "DECIMAL(10,2)");
    assert!(orders.columns()[0].numeric && !orders.columns()[2].numeric);

    let first = orders.fetch(0, 256).unwrap();
    assert_eq!(first.rows(), 256);
    assert_eq!(text(&first, 0, 2).as_deref(), Some("paid"));
    assert_eq!(text(&first, 3, 2), None);
    assert_eq!(text(&first, 3, 5).as_deref(), Some("[a, b]"));
    let last = orders.fetch(9_990, 256).unwrap();
    assert_eq!((last.start, last.rows()), (9_990, 10));
    assert_eq!(text(&last, 9, 0).as_deref(), Some("9999"));
    assert_eq!(orders.known_len(), Some(10_000));
    let back = orders.fetch(100, 2).unwrap();
    assert_eq!(text(&back, 0, 0).as_deref(), Some("100"));
}

#[test]
fn counting_leaves_the_rows_readable() {
    let folder = shop();
    let lake = open(&folder);
    let mut orders = rows(&lake, "FROM sales.orders ORDER BY id");
    assert_eq!(
        text(&orders.fetch(0, 10).unwrap(), 9, 0).as_deref(),
        Some("9")
    );
    assert_eq!(orders.count().unwrap(), 10_000);
    let later = orders.fetch(5_000, 10).unwrap();
    assert_eq!(text(&later, 0, 0).as_deref(), Some("5000"));
}

#[test]
fn a_change_says_how_many_rows_and_an_odd_statement_still_shows_rows() {
    let folder = shop();
    let lake = open(&folder);
    let changed = |sql: &str| match lake.run(sql).unwrap() {
        Ran::Done { rows } => rows,
        Ran::Rows(rows) => panic!("no rows, got {:?}", rows.columns()),
    };
    assert_eq!(
        changed("UPDATE sales.orders SET status = 'x' WHERE id < 5"),
        Some(5)
    );
    assert_eq!(
        changed("WITH n AS (SELECT 1) INSERT INTO sales.customers SELECT 7, 'a', 'b' FROM n"),
        Some(1)
    );
    assert_eq!(changed("CREATE TABLE sales.t (a INT)"), None);
    let mut shown = rows(&lake, "SHOW ALL TABLES");
    assert!(shown.fetch(0, 100).unwrap().rows() > 0);
    let mut twice = rows(&lake, "SELECT 1 AS a, 2 AS a, NULL AS b");
    let page = twice.fetch(0, 5).unwrap();
    assert_eq!(text(&page, 0, 1).as_deref(), Some("2"));
    assert_eq!(text(&page, 0, 2), None);
}

#[test]
fn a_mistake_is_placed_in_the_statement_as_written() {
    let folder = shop();
    let lake = open(&folder);
    let error = lake.run("SELECT nope FROM sales.orders").unwrap_err();
    let failure = error.failure().unwrap();
    assert_eq!(failure.at, Some(7), "{failure:?}");
    assert!(failure.message.contains("nope"), "{failure:?}");
    let error = lake
        .run("SELECT id FROM sales.orders WHER id = 1 x")
        .unwrap_err();
    assert!(error.failure().unwrap().at.is_some(), "{error:?}");
}

#[test]
fn a_transaction_is_followed_from_start_to_end() {
    let folder = shop();
    let lake = open(&folder);
    assert_eq!(lake.transaction(), Transaction::Idle);
    lake.run("BEGIN").unwrap();
    assert_eq!(lake.transaction(), Transaction::Open);
    lake.run("DELETE FROM sales.orders").unwrap();
    lake.run("SELECT nope").unwrap_err();
    lake.run("ROLLBACK").unwrap();
    assert_eq!(lake.transaction(), Transaction::Idle);
    assert_eq!(rows(&lake, "FROM sales.orders").count().unwrap(), 10_000);
}

#[test]
fn a_statement_can_be_stopped_from_another_thread() {
    let folder = shop();
    let lake = open(&folder);
    let canceller = lake.canceller();
    let stop = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        canceller.cancel();
    });
    let mut slow = rows(
        &lake,
        "SELECT count(*) FROM range(100000000000) a WHERE hash(a.range) = 1",
    );
    let error = slow.fetch(0, 1).unwrap_err();
    drop(slow);
    stop.join().unwrap();
    assert!(error.interrupted(), "{error:?}");
    assert_eq!(rows(&lake, "SELECT 1").fetch(0, 1).unwrap().rows(), 1);
    // A question's read, beside the person's connection.
    let canceller = lake.canceller();
    let stop = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        canceller.cancel();
    });
    let slow = "SELECT count(*) FROM range(100000000000) a WHERE hash(a.range) = 1";
    let error = lake.read_only_rows(slow, 1).unwrap_err();
    stop.join().unwrap();
    assert!(error.interrupted(), "{error:?}");
    lake.read_only_rows("SELECT 1", 1).unwrap();
}

#[test]
fn opening_never_makes_a_lake() {
    let folder = Folder::new();
    let path = folder.catalog();
    let error = Lake::open(
        &Address {
            catalog: Catalog::DuckDb { path: &path },
            storage: Storage::Plain,
        },
        Opening::default(),
    )
    .unwrap_err();
    assert!(!std::path::Path::new(&path).exists(), "{error}");
}

#[test]
fn opened_read_only_nothing_in_it_changes() {
    let folder = shop();
    let path = folder.catalog();
    let lake = Lake::open(
        &Address {
            catalog: Catalog::DuckDb { path: &path },
            storage: Storage::Plain,
        },
        Opening {
            read_only: true,
            make: None,
        },
    )
    .unwrap();
    lake.run("DELETE FROM sales.orders").unwrap_err();
    assert_eq!(rows(&lake, "FROM sales.orders").count().unwrap(), 10_000);
}

/// Fails in a `DuckDB` built without the fixes its release puts on
/// `DuckLake` (`scripts/duckdb.sh`).
#[test]
fn rows_can_be_put_in_in_an_order() {
    let folder = shop();
    let lake = open(&folder);
    let sql = "INSERT INTO sales.customers (id, name) SELECT id, status FROM sales.orders \
               ORDER BY placed_at DESC";
    assert!(matches!(
        lake.run(sql).unwrap(),
        Ran::Done { rows: Some(10_000) }
    ));
}

#[test]
fn a_lake_is_made_only_when_asked() {
    let folder = Folder::new();
    let path = folder.catalog();
    let address = Address {
        catalog: Catalog::DuckDb { path: &path },
        storage: Storage::Plain,
    };
    let missing = Lake::open(&address, Opening::default()).unwrap_err();
    assert_eq!(missing.connect_problem(), ConnectProblem::NoLake);
    // A database that holds something else.
    duckdb::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE a (b INTEGER)")
        .unwrap();
    let other = Lake::open(&address, Opening::default()).unwrap_err();
    assert_eq!(other.connect_problem(), ConnectProblem::NoLake);

    let files = format!("{}/files/", folder.path().display());
    let made = Lake::open(
        &address,
        Opening {
            read_only: false,
            make: Some(&files),
        },
    )
    .unwrap();
    assert_eq!(&*made.data_path().unwrap(), files);
    made.reach_files().unwrap();
    made.run("CREATE TABLE t AS SELECT * FROM range(1000)")
        .unwrap();
    made.reach_files().unwrap();
    drop(made);
    std::fs::remove_dir_all(&files).unwrap();
    let gone = Lake::open(&address, Opening::default()).unwrap();
    let problem = gone.reach_files().unwrap_err().connect_problem();
    assert_eq!(problem, ConnectProblem::FilesUnreachable);
}

/// Why a figure changed is one statement, written for any dialect: it
/// runs on `DuckDB` as it is, each day's orders told apart by status.
#[test]
fn a_change_is_told_apart_in_one_read() {
    use sequelizer_context::ask::Day;
    use sequelizer_engine::question::Step;
    use sequelizer_sql::Dialect;
    use sequelizer_sql::behind::Behind;
    use sequelizer_sql::blanks::reads;
    use sequelizer_sql::why::{Against, Side, Stretches, ways, write};

    let folder = shop();
    let lake = open(&folder);
    let catalog = lake.catalog().unwrap();
    let sql = "SELECT date_trunc('day', placed_at) AS day, count(*) AS orders \
               FROM sales.orders GROUP BY 1";
    let behind = Behind::of(Dialect::DuckDb, sql).unwrap();
    let ways = ways(
        Dialect::DuckDb,
        &reads(Dialect::DuckDb, sql, &catalog, &["main"]),
        &catalog,
        |_| None,
    );
    assert!(ways.iter().any(|way| &*way.said == "status"), "{ways:?}");
    // The seventh day has only 1,360 of its minutes.
    let day = Day::new(2025, 1, 7).unwrap();
    let two = Stretches::of(
        Step::Day,
        day,
        Against::Before,
        Day::new(2026, 1, 1).unwrap(),
    )
    .unwrap();
    let side = |(from, until)| Side {
        behind: &behind,
        held: &[],
        within: Some((0, from, until)),
    };
    let asked = write(Dialect::DuckDb, 1, side(two.now), side(two.before), &ways).unwrap();
    let read = rows(&lake, &asked).fetch(0, 100).unwrap();
    let cell = |row, column| text(&read, row, column);
    let figures = [cell(0, 0), cell(0, 3), cell(0, 5)].map(Option::unwrap);
    assert_eq!(figures, ["0", "1360", "1440"]);
    let paid = (0..read.rows()).find(|row| cell(*row, 1).as_deref() == Some("paid"));
    let paid = paid.unwrap();
    assert_eq!(
        [cell(paid, 3), cell(paid, 5)].map(Option::unwrap),
        ["340", "360"]
    );
}
