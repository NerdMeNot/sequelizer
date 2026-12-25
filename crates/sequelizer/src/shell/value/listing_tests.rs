//! What a list counts, and by which of the other filters.

use sequelizer_context::{Catalog, Column, Reference};
use sequelizer_engine::question::Accepts;

use super::*;
use crate::shell::dashboards::hears::read_by;

fn source(rows: u64) -> Source {
    let table = |name: &str, columns: &[(&str, &str)], rows| {
        let columns = columns.iter().map(|(name, kind)| Column::new(name, kind));
        Table::new(Name::new("public", name), columns.collect()).with_rows(rows)
    };
    let to = |column: &str, table: &str, key: &str| {
        Reference::new(&[column], Name::new("public", table), &[key])
    };
    let airlines = table("airlines", &[("carrier", "text"), ("name", "text")], 16);
    let airports = table("airports", &[("faa", "text"), ("tz", "text")], 1_400);
    let columns = [
        ("carrier", "text"),
        ("origin", "text"),
        ("left_at", "timestamp with time zone"),
    ];
    let flights = table("flights", &columns, rows).with_references(vec![
        to("carrier", "airlines", "carrier"),
        to("origin", "airports", "faa"),
    ]);
    Source {
        catalog: Catalog::new(vec![airlines, airports, flights]).into(),
        search_path: vec!["public".into()],
        ..Source::default()
    }
}

fn on(column: &str) -> Blank {
    Blank {
        accepts: Accepts::List,
        from: Some(column.into()),
        many: true,
        ..Blank::named(column.rsplit('.').next().unwrap())
    }
}

/// The list of `blank` where a tile counts flights.
fn list(blank: &Blank, others: &[Other<'_>], source: &Source, gently: bool) -> Option<Listing> {
    let asks = Asks {
        sql: "SELECT count(*) FROM flights f".into(),
        ..Asks::default()
    };
    let reads = [read_by(&asks, source)];
    let nobody = WeakEntity::new_invalid();
    Listing::new(blank, &reads, others, source, (nobody, gently))
}

#[test]
fn a_filter_counts_what_the_others_leave() {
    let source = source(300_000);
    let (origin, mut since) = (on("public.airports.faa"), Blank::named("since"));
    since.accepts = Accepts::Date;
    let others = [
        Other {
            filter: &origin,
            value: Value::Many(vec!["JFK".into()]),
            times: Vec::new(),
        },
        Other {
            filter: &since,
            value: Value::One("2013-07".into()),
            times: vec!["public.flights.left_at"],
        },
    ];
    // Its list is the airlines' own, and what is counted is flights.
    let listing = list(&on("public.airlines.carrier"), &others, &source, false).unwrap();
    let sql = listing.sql("").unwrap();
    assert!(sql.contains("FROM public.airlines"), "{sql}");
    assert!(sql.contains("name AS called"), "{sql}");
    assert!(sql.contains("origin = 'JFK'"), "{sql}");
    assert!(sql.contains("left_at >= DATE '2013-07-01'"), "{sql}");
    assert_eq!(
        listing.said().unwrap(),
        "Counted with Faa and Since as they are."
    );
    // Anything but it is held to as well.
    let others = [Other {
        filter: &origin,
        value: Value::AllBut(vec!["JFK".into()]),
        times: Vec::new(),
    }];
    let listing = list(&on("public.flights.carrier"), &others, &source, false).unwrap();
    let sql = listing.sql("").unwrap();
    assert!(sql.contains("NOT IN ('JFK')"), "{sql}");
}

#[test]
fn a_large_table_is_never_counted_to_open_a_list() {
    for (rows, gently, counts) in [
        (900_000, false, true),
        (900_000, true, false),
        (40_000_000, false, false),
    ] {
        let source = source(rows);
        // Names are looked up all the same.
        let listing = list(&on("public.flights.carrier"), &[], &source, gently).unwrap();
        assert_eq!(listing.counts(), counts, "{rows}");
        assert_eq!(listing.said(), None);
        // A time has neither: the statistics say what they can.
        let plain = list(&on("public.flights.left_at"), &[], &source, gently);
        assert_eq!(plain.is_some(), counts, "{rows}");
    }
}
