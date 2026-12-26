//! The SQL Sequelizer writes for questions and dashboards, and what a
//! press on an answer asks next, run on a server as it is written: by the
//! person's session and by the AI's.

use sequelizer_context::ask::Day;
use sequelizer_context::ask::overview::plan;
use sequelizer_context::atlas::{Probe, Seen};
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::question::Step;
use sequelizer_engine::result::{Cell, Limits};
use sequelizer_engine::{AiAccess, AiScope, Marked, Personal};
use sequelizer_mysql::{AiMySql, Reading};
use sequelizer_pg::atlas::{probe_sql, seen};
use sequelizer_pg::table_overview::{counts, groups, months};
use sequelizer_pg::values::{held_probe, span_probe, spelled_probe, value_probe};
use sequelizer_sql::Dialect;
use sequelizer_sql::begin::begin;
use sequelizer_sql::behind::Behind;
use sequelizer_sql::blanks::reads;
use sequelizer_sql::listed::{counted, listed, things};
use sequelizer_sql::why::{Against, Side, Stretches, ways, write};

use crate::common::{Shop, options};

const MINE: Dialect = Dialect::MySql;

struct Made {
    shop: Shop,
    ai: AiMySql,
    catalog: Catalog,
}

/// 2,000 orders an hour apart from 1 January 2026.
fn shop() -> Made {
    let shop = Shop::with(
        "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(50));
         INSERT INTO customers VALUES (1, 'Ada'), (2, 'Bo');
         CREATE TABLE orders (id INT PRIMARY KEY, customer_id INT, status VARCHAR(20),
           total DECIMAL(10,2), is_gift TINYINT(1), placed_at DATETIME, paid_at DATETIME,
           FOREIGN KEY (customer_id) REFERENCES customers (id));
         INSERT INTO orders WITH RECURSIVE n (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n
           WHERE i < 999) SELECT * FROM (SELECT i + 1000 * k AS i, 1 + i % 2 AS c,
           IF((i + 1000 * k) % 5, 'paid', 'open') AS s, i + 1000 * k AS t, i % 2 AS g,
           '2026-01-01' + INTERVAL (i + 1000 * k) HOUR AS a,
           IF(i % 5, NOW(), NULL) AS p FROM n JOIN (SELECT 0 AS k UNION SELECT 1) j) o",
    );
    let ai = AiMySql::connect(shop.io.handle(), &options(&shop.name)).unwrap();
    let catalog = shop.server.catalog().unwrap();
    Made { shop, ai, catalog }
}

/// What the AI's session reads: it takes what Sequelizer writes.
fn asked(made: &Made, sql: &str) -> Vec<Box<[Option<Box<str>>]>> {
    let reading = Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (Personal::Never, Marked::default()),
    };
    let read = made.ai.read(sql, &reading);
    read.unwrap_or_else(|error| panic!("{sql}: {error}")).rows
}

fn rows(made: &Made, sql: &str) -> Vec<Vec<String>> {
    asked(made, sql);
    let (columns, page) = made
        .shop
        .server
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
    let made = shop();
    let table = made
        .catalog
        .tables()
        .iter()
        .find(|t| *t.name.table == *"orders")
        .unwrap();
    let begun = begin(table, &made.catalog, None).unwrap();
    let looked = rows(&made, &begun.look(MINE).unwrap()).remove(0);
    let looked: Vec<Option<Box<str>>> = looked.into_iter().map(|c| Some(c.into())).collect();
    let (begun, step) = begun.looked(Some(&looked), Day::new(2026, 4, 1).unwrap());
    assert_eq!(step, Step::Week);
    let tiles = begun.dashboard(MINE, step);
    assert!(tiles.len() > 3, "{}", tiles.len());
    for tile in tiles {
        assert!(!rows(&made, &tile.asks.sql).is_empty(), "{}", tile.asks.sql);
    }
}

#[test]
fn an_answer_is_looked_into_on_any_step() {
    let made = shop();
    let sql = "SELECT DATE_FORMAT(placed_at, '%Y-%m-01') AS month, sum(total) AS total \
               FROM orders GROUP BY 1 ORDER BY 1";
    let months = rows(&made, sql);
    let behind = Behind::of(MINE, sql).unwrap();
    assert_eq!(behind.step(0), Some(Step::Month));
    let held = [(0, Some(&*months[1][0]))];
    assert_eq!(rows(&made, &behind.rows(&held).unwrap()).len(), 200);
    for step in [Step::Hour, Step::Day, Step::Week, Step::Quarter, Step::Year] {
        let stepped = behind.stepped(0, step, &[]).unwrap();
        let read = rows(&made, &stepped);
        let again = Behind::of(MINE, &stepped).unwrap();
        assert_eq!(again.step(0), Some(step), "{stepped}");
        assert!(read[0][0].starts_with("202"), "{stepped}: {read:?}");
    }
    let days = rows(&made, &behind.stepped(0, Step::Day, &held).unwrap());
    assert_eq!(days.len(), 28);
}

#[test]
fn a_change_is_told_apart_in_one_read() {
    let made = shop();
    let sql = "SELECT date(placed_at) AS day, count(*) AS orders FROM orders GROUP BY 1";
    let behind = Behind::of(MINE, sql).unwrap();
    let ways = ways(
        MINE,
        &reads(MINE, sql, &made.catalog, &["main"]),
        &made.catalog,
        |_| None,
    );
    assert!(ways.iter().any(|way| &*way.said == "status"), "{ways:?}");
    let day = |month, day| Day::new(2026, month, day).unwrap();
    // The last day has only its first eight hours.
    let two = Stretches::of(Step::Day, day(3, 25), Against::Before, day(12, 1)).unwrap();
    let side = |(from, until)| Side {
        behind: &behind,
        held: &[],
        within: Some((0, from, until)),
    };
    let asked = write(MINE, 1, side(two.now), side(two.before), &ways).unwrap();
    let read = rows(&made, &asked);
    let whole = &read[0];
    assert_eq!(
        [&*whole[0], &*whole[3], &*whole[5]],
        ["0", "8", "24"],
        "{asked}"
    );
}

#[test]
fn what_the_ai_looks_up_is_found() {
    let made = shop();
    let is = |sql: &str| !asked(&made, sql).is_empty();
    let status = ("main", "orders", "status");
    assert!(is(&value_probe(status, "paid", MINE)));
    assert!(!is(&value_probe(status, "gone", MINE)));
    let spelled = asked(&made, &spelled_probe(status, &["PAID"], MINE));
    assert_eq!(spelled[0].last().unwrap().as_deref(), Some("paid"));
    assert_eq!(asked(&made, &held_probe(status, 5, MINE)).len(), 2);
    let placed = ("main", "orders", "placed_at");
    asked(
        &made,
        &span_probe(placed, ("2026-01-01", "2026-02-01"), MINE),
    );

    let table = made
        .catalog
        .tables()
        .iter()
        .find(|t| *t.name.table == *"orders");
    let plan = plan(table.unwrap(), None);
    assert_eq!(
        asked(&made, &counts(&plan, MINE))[0][0].as_deref(),
        Some("2000")
    );
    let months = asked(&made, &months(&plan, MINE).unwrap());
    assert!(
        months.iter().any(|m| m[0].as_deref() == Some("2026-02")),
        "{months:?}"
    );
    for (column, sql) in groups(&plan, MINE) {
        assert!(is(&sql), "{column}");
    }
}

#[test]
fn what_is_known_is_held_against_the_rows() {
    let made = shop();
    let orders = Name::new("main", "orders");
    let left_out = |sample| Probe::LeftOut {
        column: "status".into(),
        values: vec!["paid".into()],
        leaves_out: true,
        sample,
    };
    let rows = 2_000;
    for (probe, expected) in [
        (
            Probe::Range {
                column: "total".into(),
            },
            Seen::Range {
                rows,
                fractional: 0,
                min: Some(0.0),
                max: Some(1999.0),
            },
        ),
        (
            Probe::Values {
                column: "is_gift".into(),
            },
            Seen::Values {
                rows,
                values: vec![("0".into(), 1_000), ("1".into(), 1_000)],
            },
        ),
        (
            Probe::Matches {
                column: "customer_id".into(),
                to: Name::new("main", "customers"),
                to_column: "id".into(),
            },
            Seen::Matches {
                checked: 1_000,
                missing: 0,
            },
        ),
        (
            left_out(None),
            Seen::LeftOut {
                rows,
                dropped: 1_600,
            },
        ),
        (
            Probe::Repeats {
                columns: vec!["customer_id".into(), "status".into()],
            },
            Seen::Repeats { rows, distinct: 4 },
        ),
        (
            Probe::Filled {
                column: "status".into(),
                value: "paid".into(),
                times: vec!["paid_at".into()],
            },
            Seen::Filled {
                rows: 1_600,
                filled: vec![1_600],
            },
        ),
    ] {
        let sql = probe_sql(&orders, &probe, MINE);
        let mut found = seen(&probe, &asked(&made, &sql)).unwrap();
        if let Seen::Values { values, .. } = &mut found {
            values.sort();
        }
        assert_eq!(found, expected, "{sql}");
    }
    let sampled = left_out(Some(50));
    assert!(seen(&sampled, &asked(&made, &probe_sql(&orders, &sampled, MINE))).is_some());
}

#[test]
fn the_values_to_pick_from_are_named_and_counted() {
    let made = shop();
    let orders = made.catalog.get(&Name::new("main", "orders")).unwrap();
    let things = things(&made.catalog, orders, "customer_id").unwrap();
    let counted = counted(MINE, &orders.name, "customer_id");
    for (typed, many) in [("", 2), ("ad", 1)] {
        let of = (&orders.name, "customer_id");
        let sql = listed(MINE, of, Some(things), (Some(&counted), false), typed, 200).unwrap();
        let read = rows(&made, &sql);
        assert_eq!(read.len(), many, "{sql}");
        assert_eq!(read[0][..3], ["1", "Ada", "1000"], "{sql}");
    }
}
