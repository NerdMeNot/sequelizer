//! The SQL Sequelizer writes for questions and dashboards, and what a
//! press on an answer asks next, run on a file as it is written.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

use sequelizer_context::Catalog;
use sequelizer_context::ask::Day;
use sequelizer_engine::question::Step;
use sequelizer_engine::result::Cell;
use sequelizer_sql::Dialect;
use sequelizer_sql::begin::begin;
use sequelizer_sql::behind::Behind;
use sequelizer_sql::blanks::reads;
use sequelizer_sql::why::{Against, Side, Stretches, ways, write};
use sequelizer_sqlite::Sqlite;

const LITE: Dialect = Dialect::Sqlite;

struct Made(std::path::PathBuf, Sqlite, Catalog);

impl Drop for Made {
    fn drop(&mut self) {
        // Left behind, it is in the temporary folder.
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// 2,000 orders an hour apart from 1 January 2026.
fn shop(name: &str) -> Made {
    let folder =
        std::env::temp_dir().join(format!("sqz-sqlite-asked-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = Sqlite::open(&folder.join("shop.db").to_string_lossy(), true).unwrap();
    for sql in [
        "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT)",
        "INSERT INTO customers VALUES (1, 'Ada'), (2, 'Bo')",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INT REFERENCES customers, \
         status TEXT, total DECIMAL(10,2), placed_at DATETIME)",
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 1999) \
         INSERT INTO orders SELECT i, 1 + i % 2, iif(i % 5, 'paid', 'open'), i, \
         datetime('2026-01-01', i || ' hours') FROM n",
    ] {
        file.run(sql).unwrap();
    }
    let catalog = file.catalog().unwrap();
    Made(folder, file, catalog)
}

fn rows(made: &Made, sql: &str) -> Vec<Vec<String>> {
    let (columns, page) = made
        .1
        .read_only_rows(sql, 200)
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    (0..page.rows())
        .map(|row| {
            (0..columns.len())
                .map(|column| match page.cell(row, column).unwrap() {
                    Cell::Null => "NULL".into(),
                    Cell::Text { text, .. } => text.into(),
                })
                .collect()
        })
        .collect()
}

#[test]
fn a_dashboard_made_from_a_table_runs() {
    let made = shop("made");
    let table = made
        .2
        .tables()
        .iter()
        .find(|t| *t.name.table == *"orders")
        .unwrap();
    let begun = begin(table, &made.2, None).unwrap();
    let looked = rows(&made, &begun.look(LITE).unwrap()).remove(0);
    let looked: Vec<Option<Box<str>>> = looked.into_iter().map(|c| Some(c.into())).collect();
    let (begun, step) = begun.looked(Some(&looked), Day::new(2026, 4, 1).unwrap());
    assert_eq!(step, Step::Week);
    let tiles = begun.dashboard(LITE, step);
    assert!(tiles.len() > 3, "{}", tiles.len());
    for tile in tiles {
        assert!(!rows(&made, &tile.asks.sql).is_empty(), "{}", tile.asks.sql);
    }
}

#[test]
fn an_answer_is_looked_into_on_any_step() {
    let made = shop("looked");
    let sql = "SELECT date(placed_at, 'start of month') AS month, sum(total) AS total \
               FROM orders GROUP BY 1 ORDER BY 1";
    let months = rows(&made, sql);
    let behind = Behind::of(LITE, sql).unwrap();
    assert_eq!(behind.step(0), Some(Step::Month));
    let held = [(0, Some(&*months[1][0]))];
    assert_eq!(rows(&made, &behind.rows(&held).unwrap()).len(), 200);
    for step in [Step::Hour, Step::Day, Step::Week, Step::Quarter, Step::Year] {
        let stepped = behind.stepped(0, step, &[]).unwrap();
        let read = rows(&made, &stepped);
        let again = Behind::of(LITE, &stepped).unwrap();
        assert_eq!(again.step(0), Some(step), "{stepped}");
        assert!(read[0][0].starts_with("202"), "{stepped}: {read:?}");
    }
    let days = rows(&made, &behind.stepped(0, Step::Day, &held).unwrap());
    assert_eq!(days.len(), 28);
}

#[test]
fn a_change_is_told_apart_in_one_read() {
    let made = shop("why");
    let sql = "SELECT date(placed_at) AS day, count(*) AS orders FROM orders GROUP BY 1";
    let behind = Behind::of(LITE, sql).unwrap();
    let ways = ways(LITE, &reads(LITE, sql, &made.2, &["main"]), &made.2, |_| {
        None
    });
    assert!(ways.iter().any(|way| &*way.said == "status"), "{ways:?}");
    let day = |month, day| Day::new(2026, month, day).unwrap();
    // The last day has only its first eight hours.
    let two = Stretches::of(Step::Day, day(3, 25), Against::Before, day(12, 1)).unwrap();
    let side = |(from, until)| Side {
        behind: &behind,
        held: &[],
        within: Some((0, from, until)),
    };
    let asked = write(LITE, 1, side(two.now), side(two.before), &ways).unwrap();
    let read = rows(&made, &asked);
    let whole = &read[0];
    assert_eq!(
        [&*whole[0], &*whole[3], &*whole[5]],
        ["0", "8", "24"],
        "{asked}"
    );
}
