//! What each press offers, and the SQL that comes of it, without a server.

use sequelizer_context::{Catalog, Column, Reference};
use sequelizer_engine::question::Asks;

use super::*;

const MONTHLY: &str = "SELECT date_trunc('month', refunded_at) AS month, reason, count(*) AS refunds\n\
    FROM sales.refunds\nWHERE amount > :least\nGROUP BY 1, 2";

fn source() -> Source {
    let refunds = Table::new(
        Name::new("sales", "refunds"),
        vec![
            Column::new("id", "bigint"),
            Column::new("order_id", "bigint"),
            Column::new("reason", "text"),
            Column::new("amount", "numeric"),
            Column::new("refunded_at", "timestamp with time zone"),
        ],
    )
    .with_references(vec![Reference::new(
        &["order_id"],
        Name::new("sales", "orders"),
        &["id"],
    )]);
    let orders = Table::new(
        Name::new("sales", "orders"),
        vec![Column::new("id", "bigint"), Column::new("country", "text")],
    );
    Source {
        catalog: Catalog::new(vec![refunds, orders]).into(),
        ..Source::default()
    }
}

/// What `pressed` offers on `rows`, the answer to `sql` drawn as `chart`.
fn offered(
    sql: &str,
    (columns, rows): (&[&str], &[&[&str]]),
    chart: Chart,
    pressed: Pressed,
) -> Option<Offers> {
    let source = source();
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    let asks = Asks {
        sql: sql.into(),
        ..Asks::default()
    };
    let mut sheet = Sheet::new(asks, Look::of(chart));
    sheet.read_blanks(source.dialect, &source.catalog, &path);
    let columns: Vec<Box<str>> = columns.iter().map(|name| (*name).into()).collect();
    let row = |row: &&[&str]| {
        let cell = |cell: &&str| (*cell != "∅").then(|| Box::from(*cell));
        row.iter().map(cell).collect()
    };
    let listed = Listed::new(columns, rows.iter().map(row).collect());
    let drawn = Drawn::of(&listed, &sheet.look, None);
    Looked {
        known: &|_| None,
        earlier: None,
        to: Asking {
            name: "Refunds per month",
            sheet: &sheet,
            source: &source,
        },
        listed: &listed,
        drawn: &drawn,
    }
    .offers(pressed)
}

fn said(offers: &Offers) -> Vec<&str> {
    let all = offers.groups.iter().flatten();
    all.map(|offer| &*offer.said).collect()
}

fn looked<'o>(offers: &'o Offers, said: &str) -> &'o Closer {
    let mut all = offers.groups.iter().flatten();
    match &all.find(|offer| offer.said == said).unwrap().does {
        Does::Look(closer) => closer,
        other => panic!("{other:?}"),
    }
}

const PARTS: (&[&str], &[&[&str]]) = (
    &["month", "reason", "refunds"],
    &[
        &["2026-10-01 00:00:00+00", "late", "2"],
        &["2026-10-01 00:00:00+00", "damaged", "40"],
        &["2026-11-01 00:00:00+00", "late", "8"],
    ],
);

#[test]
fn a_part_of_a_column_is_looked_into() {
    let pressed = Pressed::Mark {
        at: 0,
        part: Some(0),
    };
    let offers = offered(MONTHLY, PARTS, Chart::Stacked, pressed).unwrap();
    assert_eq!(offers.title, "October 2026, damaged");
    assert_eq!(offers.said.as_deref(), Some("40 refunds"));
    assert_eq!(
        said(&offers),
        [
            "See the rows",
            "By week",
            "By day",
            "By something else\u{2026}",
            "Only damaged",
            "Leave out damaged",
            "Mark an event here\u{2026}"
        ]
    );
    let rows = looked(&offers, "See the rows");
    assert_eq!(rows.name, "Refunds, October 2026, damaged");
    assert_eq!(
        &*rows.sheet.asks.sql,
        "SELECT *\nFROM sales.refunds\nWHERE amount > :least\n  \
         AND date_trunc('month', refunded_at) = '2026-10-01 00:00:00+00'\n  \
         AND reason = 'damaged'"
    );
    // Its filter comes along.
    assert!(rows.sheet.blank("least").is_some());
    let days = looked(&offers, "By day");
    assert_eq!(days.sheet.look.chart, Chart::Columns);
    assert!(
        days.sheet
            .asks
            .sql
            .contains("date_trunc('day', refunded_at) AS day")
    );
}

#[test]
fn a_whole_column_of_parts_is_the_month_alone() {
    let pressed = Pressed::Mark { at: 1, part: None };
    let offers = offered(MONTHLY, PARTS, Chart::Stacked, pressed).unwrap();
    assert_eq!(offers.title, "November 2026");
    assert!(!said(&offers).iter().any(|said| said.starts_with("Only")));
}

#[test]
fn a_key_opens_what_it_points_at_and_what_points_at_it() {
    let listing = "SELECT * FROM sales.refunds";
    let rows: (&[&str], &[&[&str]]) = (
        &["id", "order_id", "reason", "amount", "refunded_at"],
        &[&["1", "42", "∅", "9.5", "2026-10-01"]],
    );
    let cell = |column| Pressed::Cell { row: 0, column };
    let offers = offered(listing, rows, Chart::Table, cell(1)).unwrap();
    let order = looked(&offers, "Open it in orders");
    assert_eq!(order.name, "Orders, id 42");
    assert_eq!(
        &*order.sheet.asks.sql,
        "SELECT *\nFROM sales.orders\nWHERE id = '42'"
    );
    let empty = offered(listing, rows, Chart::Table, cell(2)).unwrap();
    assert_eq!(said(&empty), ["Only empty ones", "Leave out empty ones"]);
    let amount = offered(listing, rows, Chart::Table, cell(3)).unwrap();
    assert_eq!(
        said(&amount),
        [
            "Only over 9.5",
            "Only under 9.5",
            "Only 9.5",
            "Leave out 9.5",
            "Copy"
        ]
    );

    let orders = "SELECT id, country FROM sales.orders";
    let rows: (&[&str], &[&[&str]]) = (&["id", "country"], &[&["42", "DE"]]);
    let offers = offered(orders, rows, Chart::Table, cell(0)).unwrap();
    assert_eq!(
        &*looked(&offers, "Its refunds").sheet.asks.sql,
        "SELECT *\nFROM sales.refunds\nWHERE order_id = '42'"
    );
}

#[test]
fn a_column_is_counted_summed_and_put_in_order() {
    let listing = "SELECT reason, amount, refunded_at FROM sales.refunds";
    let rows: (&[&str], &[&[&str]]) = (
        &["reason", "amount", "refunded_at"],
        &[&["late", "9.5", "2026-10-01"]],
    );
    let head = |at| offered(listing, rows, Chart::Table, Pressed::Head(at)).unwrap();
    assert_eq!(said(&head(0)), ["A to Z", "Z to A", "How many of each"]);
    assert_eq!(said(&head(1)).len(), 4);
    assert_eq!(
        said(&head(2)),
        ["Oldest first", "Newest first", "How many over time"]
    );
}

#[test]
fn what_cant_be_looked_behind_can_still_be_copied_and_sorted() {
    let joined = "SELECT reason, 1 AS n FROM a UNION SELECT reason, 2 FROM b";
    let rows: (&[&str], &[&[&str]]) = (&["reason", "n"], &[&["late", "1"], &["x", "2"]]);
    let cell = Pressed::Cell { row: 0, column: 0 };
    let offers = offered(joined, rows, Chart::Table, cell).unwrap();
    assert_eq!(said(&offers), ["Copy"]);
    let mark = Pressed::Mark {
        at: 0,
        part: Some(0),
    };
    assert!(offered(joined, rows, Chart::Bars, mark).is_none());
    let head = offered(joined, rows, Chart::Table, Pressed::Head(1)).unwrap();
    assert_eq!(said(&head), ["Smallest first", "Largest first"]);
}

#[test]
fn moments_are_said_by_the_stretch_they_start() {
    for (step, expected) in [
        (Step::Year, "2026"),
        (Step::Quarter, "Q4 2026"),
        (Step::Month, "October 2026"),
        (Step::Week, "the week of 5 Oct 2026"),
        (Step::Day, "5 Oct 2026"),
        (Step::Hour, "5 Oct 2026, 09:00"),
    ] {
        assert_eq!(moment_said("2026-10-05 09:00:00+00", Some(step)), expected);
    }
    assert_eq!(moment_said("Mug", Some(Step::Day)), "Mug");
}

/// Only once there is a stretch before it to hold it against: the first
/// one shown has none, and a year before would only seem empty.
#[test]
fn a_figure_over_time_says_why_it_changed() {
    let part = |at| Pressed::Mark { at, part: Some(0) };
    let first = offered(MONTHLY, PARTS, Chart::Stacked, part(0)).unwrap();
    assert!(!said(&first).contains(&"Why did it change?"));
    let next = offered(
        MONTHLY,
        PARTS,
        Chart::Stacked,
        Pressed::Mark { at: 1, part: None },
    );
    let next = next.unwrap();
    assert_eq!(said(&next)[0], "Why did it change?");
    let Does::Why(asked) = &next.groups[0][0].does else {
        panic!("a change");
    };
    assert_eq!(
        (&*asked.title, &*asked.measure),
        ("November 2026", "refunds")
    );
    assert!(asked.sums);
    let others: Vec<&str> = asked.others.iter().map(|other| &*other.said).collect();
    assert_eq!(others, ["October 2026"]);
    let sql = &asked.others[0].sql;
    assert!(
        sql.contains("refunded_at >= '2026-11-01'") || sql.contains("2026-11-01"),
        "{sql}"
    );
}
