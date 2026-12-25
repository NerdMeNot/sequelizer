//! Which tiles hear a filter, and the SQL they then ask.

use sequelizer_context::ask::period::Day;
use sequelizer_context::{Column, Reference};
use sequelizer_engine::chart::Look;

use super::*;
use crate::shell::questions::sheet::{Sheet, Value};

fn source() -> Source {
    let table = |name: &str, columns: &[(&str, &str)]| {
        let columns = columns.iter().map(|(name, kind)| Column::new(name, kind));
        Table::new(Name::new("public", name), columns.collect())
    };
    let to = |column: &str, table: &str, key: &str| {
        Reference::new(&[column], Name::new("public", table), &[key])
    };
    let airlines = table("airlines", &[("carrier", "text"), ("name", "text")]);
    let airports = table("airports", &[("faa", "text"), ("tz", "text")]);
    let flights = table(
        "flights",
        &[
            ("carrier", "text"),
            ("origin", "text"),
            ("dest", "text"),
            ("left_at", "timestamp with time zone"),
        ],
    )
    .with_references(vec![
        to("carrier", "airlines", "carrier"),
        to("origin", "airports", "faa"),
    ]);
    let weather = table("weather", &[("origin", "text"), ("temp", "real")])
        .with_references(vec![to("origin", "airports", "faa")]);
    Source {
        catalog: Catalog::new(vec![airlines, airports, flights, weather]).into(),
        search_path: vec!["public".into()],
        ..Source::default()
    }
}

fn asks(sql: &str) -> Asks {
    Asks {
        sql: sql.into(),
        ..Asks::default()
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

/// The SQL a tile asks with `filter` holding `value`.
fn asked(sql: &str, shown: &Shown, filter: &Blank, value: Value) -> Option<String> {
    let (source, asks) = (source(), asks(sql));
    let Heard::Column(reach) = heard(filter, shown, &asks, &source)? else {
        panic!("a blank");
    };
    let mut sheet = Sheet::new(asks, Look::default());
    let today = Day::new(2026, 12, 25).unwrap();
    assert!(sheet.held_to(source.dialect, reach, filter, value, today));
    Some(sheet.sql(source.dialect, today).unwrap())
}

const FLIGHTS: &str = "SELECT count(*) FROM flights f";

#[test]
fn a_filter_reaches_the_same_key_wherever_it_is() {
    let one = |value: &str| Value::Many(vec![value.into()]);
    let shown = Shown::of(1);
    // Its own column, the one its list is from, and another that points
    // where that one does.
    for (sql, from, wanted) in [
        (FLIGHTS, "public.flights.origin", "f.origin = 'JFK'"),
        (FLIGHTS, "public.airports.faa", "f.origin = 'JFK'"),
        (
            "SELECT avg(temp) FROM weather",
            "public.flights.origin",
            "weather.origin = 'JFK'",
        ),
    ] {
        let sql = asked(sql, &shown, &on(from), one("JFK")).unwrap();
        assert!(sql.ends_with(&format!("WHERE {wanted}")), "{sql}");
    }
    // One step away.
    let name = asked(FLIGHTS, &shown, &on("public.airlines.name"), one("Delta")).unwrap();
    assert!(
        name.ends_with("f.carrier IN (SELECT carrier FROM public.airlines WHERE name = 'Delta')"),
        "{name}"
    );
    // Nothing there has it, or it isn't one query's rows.
    let weather = "SELECT avg(temp) FROM weather";
    let carrier = on("public.airlines.carrier");
    assert_eq!(asked(weather, &shown, &carrier, one("DL")), None);
    let both = "SELECT origin FROM flights UNION SELECT origin FROM weather";
    assert_eq!(
        asked(both, &shown, &on("public.airports.faa"), one("JFK")),
        None
    );
}

#[test]
fn a_persons_word_goes_first() {
    let origin = on("public.airports.faa");
    let nothing = Shown::of(1).filling("faa", None);
    assert_eq!(heard(&origin, &nothing, &asks(FLIGHTS), &source()), None);
    let dest = Fed::Column("public.flights.dest".into());
    let shown = Shown::of(1).filling("faa", Some(dest));
    let sql = asked(FLIGHTS, &shown, &origin, Value::Many(vec!["LAX".into()])).unwrap();
    assert!(sql.ends_with("WHERE f.dest = 'LAX'"), "{sql}");
}

#[test]
fn days_go_from_and_up_to_with_the_last_one_in() {
    let day = Blank {
        accepts: Accepts::Date,
        ..Blank::named("day")
    };
    let column: Box<str> = "public.flights.left_at".into();
    let from = Shown::of(1).filling("day", Some(Fed::Column(column.clone())));
    let until = Shown::of(1).filling("day", Some(Fed::Until(column)));
    let value = || Value::One("start of this month".into());
    let sql = asked(FLIGHTS, &from, &day, value()).unwrap();
    assert!(
        sql.contains("f.left_at >= ") && sql.contains("2026-12-01"),
        "{sql}"
    );
    let sql = asked(FLIGHTS, &until, &day, value()).unwrap();
    assert!(sql.ends_with("f.left_at < '2026-12-02'"), "{sql}");
    // Not said, a day is nobody's guess.
    assert_eq!(heard(&day, &Shown::of(1), &asks(FLIGHTS), &source()), None);
}

#[test]
fn new_filters_are_offered_by_how_many_tiles_hear_them() {
    let source = source();
    let monthly =
        asks("SELECT date_trunc('month', left_at) AS month, count(*) FROM flights GROUP BY 1");
    assert_eq!(
        time_of(&monthly, &source).as_deref(),
        Some("public.flights.left_at")
    );
    assert_eq!(time_of(&asks(FLIGHTS), &source), None);
    let weather = asks("SELECT avg(temp) FROM weather");
    let tiles = [read_by(&monthly, &source), read_by(&weather, &source)];
    let could = could_be_on(&tiles, &source.catalog);
    let first = &could[0];
    assert_eq!((&*first.name, first.tiles), ("origin", 2));
    let filter = filter_on(first);
    assert_eq!(filter.from.as_deref(), Some("public.flights.origin"));
    assert!(filter.many && filter.accepts == Accepts::List);
}
