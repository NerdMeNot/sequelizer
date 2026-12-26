//! Filling, narrowing, looking back and keeping, without a server.

use sequelizer_context::{Column, Reference, Table};
use sequelizer_engine::filter::Unit;

use super::*;

const PG: Dialect = Dialect::Postgres;

fn today() -> Day {
    Day::new(2026, 12, 6).unwrap()
}

fn catalog() -> Catalog {
    Catalog::new(vec![
        Table::new(
            Name::new("sales", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("order_id", "bigint"),
                Column::new("reason", "text"),
                Column::new("refunded_at", "timestamp with time zone"),
            ],
        )
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("sales", "orders"),
            &["id"],
        )]),
        Table::new(
            Name::new("sales", "orders"),
            vec![Column::new("id", "bigint"), Column::new("country", "text")],
        ),
    ])
}

const SQL: &str =
    "SELECT count(*) FROM sales.refunds WHERE refunded_at >= :since AND reason = :reason";

fn sheet() -> Sheet {
    let mut sheet = Sheet::new(
        Asks {
            sql: SQL.into(),
            ..Asks::default()
        },
        Look::default(),
    );
    sheet.read_blanks(PG, &catalog(), &["public"]);
    sheet
}

fn country(value: &str) -> Extra {
    Extra {
        handle: "refunds".into(),
        through: Some(Joined {
            columns: vec!["order_id".into()],
            schema: "sales".into(),
            table: "orders".into(),
            target_columns: vec!["id".into()],
        }),
        only: Only {
            col: Col {
                table: 0,
                name: "country".into(),
                type_name: "text".into(),
            },
            holds: Holds::Fixed(Test::OneOf([value.into()].into())),
        },
    }
}

#[test]
fn filters_are_read_from_the_columns_they_are_held_against() {
    let sheet = sheet();
    let since = sheet.blank("since").unwrap();
    assert_eq!(since.accepts, Accepts::Date);
    assert!(!since.may_be_empty);
    let reason = sheet.blank("reason").unwrap();
    assert_eq!(reason.accepts, Accepts::List);
    assert_eq!(reason.from.as_deref(), Some("sales.refunds.reason"));
    assert_eq!(
        sheet.sql(PG, today()).as_deref(),
        Ok("SELECT count(*) FROM sales.refunds WHERE refunded_at >= DATE '2026-11-06' AND TRUE")
    );
}

#[test]
fn what_was_said_of_a_filter_stays_as_the_sql_around_it_changes() {
    let mut sheet = sheet();
    let changed: Vec<Blank> = sheet
        .asks
        .blanks
        .iter()
        .map(|b| Blank {
            called: format!("My {}", b.name).into(),
            ..b.clone()
        })
        .collect();
    sheet.asks.blanks = changed;
    sheet.asks.sql = "SELECT 1 FROM sales.refunds WHERE reason = :reason LIMIT :n".into();
    sheet.read_blanks(PG, &catalog(), &["public"]);
    let names: Vec<&str> = sheet.asks.blanks.iter().map(|b| &*b.called).collect();
    assert_eq!(names, ["My reason", "N"]);
}

#[test]
fn a_needed_value_is_asked_for_by_its_own_name() {
    let mut sheet = sheet();
    sheet.set_value("since", Value::Any);
    assert_eq!(sheet.sql(PG, today()), Err(Missing::Value("Since".into())));
    sheet.set_value("since", Value::One("someday".into()));
    assert!(matches!(sheet.sql(PG, today()), Err(Missing::Wrong(_))));
    sheet.restart("since");
    assert!(sheet.sql(PG, today()).is_ok());
}

#[test]
fn a_filter_for_now_narrows_and_can_be_kept_as_its_own() {
    let mut sheet = sheet();
    sheet.extras.push(country("DE"));
    assert_eq!(sheet.extras[0].said(), ("Country".into(), "DE".into()));
    let run = sheet.sql(PG, today()).unwrap();
    assert!(
        run.ends_with(
            "AND refunds.order_id IN (SELECT id FROM sales.orders WHERE country IN ('DE'))"
        ),
        "{run}"
    );
    assert_eq!(&*sheet.asks.sql, SQL, "the question itself hasn't changed");

    sheet.keep_extras(PG).unwrap();
    assert_eq!(sheet.extras, Vec::<Extra>::new());
    assert!(sheet.asks.sql.contains("country = :country"));
    let kept = sheet.sql(PG, today()).unwrap();
    assert!(kept.contains("country = 'DE'"), "{kept}");
    sheet.set_value("country", Value::Any);
    let all = sheet.sql(PG, today()).unwrap();
    assert!(all.contains("WHERE TRUE)"), "{all}");
}

#[test]
fn kept_on_one_built_without_sql_it_stays_built() {
    let built = Built::from("sales", "refunds");
    let mut sheet = Sheet::new(
        Asks {
            sql: build::write(PG, &built).unwrap().into(),
            blanks: Vec::new(),
            built: Some(built),
        },
        Look::default(),
    );
    sheet.extras.push(country("DE"));
    sheet.keep_extras(PG).unwrap();
    let built = sheet.asks.built.as_ref().unwrap();
    assert_eq!(built.joins.len(), 1);
    assert_eq!(built.only[0].col.table, 1);
    assert!(sheet.asks.sql.contains("orders.country = :country"));
}

#[test]
fn the_period_before_is_whole_weeks_that_end_where_this_one_starts() {
    let mut sheet = sheet();
    sheet.set_value("since", Value::One("2026-11-23".into()));
    // 23 Nov to 6 Dec is two weeks.
    let before = sheet.before(PG, &catalog(), &["public"], today()).unwrap();
    assert_eq!(
        before,
        "SELECT count(*) FROM sales.refunds WHERE refunded_at >= DATE '2026-11-09' \
         AND TRUE\n  AND refunds.refunded_at < '2026-11-23'"
    );
    sheet.asks.sql = "SELECT 1 FROM sales.refunds".into();
    assert_eq!(sheet.before(PG, &catalog(), &["public"], today()), None);
}

#[test]
fn a_blank_s_name_is_free_and_reads_back_in_sql() {
    let sheet = sheet();
    assert_eq!(sheet.free_name("country"), "country");
    assert_eq!(sheet.free_name("reason"), "reason_2");
    assert_eq!(sheet.free_name("Unit price"), "unit_price");
    assert_eq!(sheet.free_name("2nd"), "n2nd");
}

#[test]
fn pills_say_what_they_hold() {
    let sheet = sheet();
    let since = sheet.blank("since").unwrap();
    assert_eq!(
        value_said(since, &sheet.value(since), today()),
        "6 Nov 2026"
    );
    let reason = sheet.blank("reason").unwrap();
    assert_eq!(value_said(reason, &Value::Any, today()), "Any");
    let two = Value::Many(vec!["late".into(), "damaged".into()]);
    assert_eq!(value_said(reason, &two, today()), "late and 1 more");
    let week = Test::InLast {
        amount: 1,
        unit: Unit::Week,
    };
    assert_eq!(test_said(&week, Family::Time), "in the last week");
}

#[test]
fn a_list_s_source_is_found_whatever_its_names_hold() {
    let catalog = Catalog::new(vec![Table::new(
        Name::new("my.schema", "a.b"),
        vec![Column::new("c.d", "text")],
    )]);
    let name = Name::new("my.schema", "a.b");
    let source = source_of(&name, "c.d");
    assert_eq!(source_in(&catalog, &source), Some((name, "c.d".into())));
    assert_eq!(source_in(&catalog, "x.y.z"), None);
}

#[test]
fn a_time_filter_holds_a_whole_period() {
    let mut sheet = sheet();
    let sql = |sheet: &Sheet| sheet.sql(PG, today()).unwrap();
    let all = "SELECT count(*) FROM sales.refunds WHERE ";
    sheet.set_value("reason", Value::One("late".into()));
    sheet.set_value("since", Value::One("last month".into()));
    let held = |from: &str, until: &str| {
        format!(
            "{all}(refunded_at >= DATE '{from}' AND refunded_at < DATE '{until}') AND reason = 'late'"
        )
    };
    assert_eq!(sql(&sheet), held("2026-11-01", "2026-12-01"));
    // The period before a month is the month before it.
    let before = sheet.before(PG, &catalog(), &["public"], today());
    assert_eq!(before, Some(held("2026-10-01", "2026-11-01")));

    let blank = sheet.blank("since").unwrap().clone();
    let said = |text: &str| value_said(&blank, &Value::One(text.into()), today());
    assert_eq!(said("last month"), "Last month");
    assert_eq!(said("2026-10-05"), "5 Oct 2026");
    assert_eq!(said("2025-01-01 to 2025-03-31"), "1 Jan 2025 – 31 Mar 2025");
}

#[test]
fn what_a_filter_holds_is_kept_on_one_line() {
    let odd: Box<str> = "a\tb\\n\nc".into();
    let held = [
        Value::Any,
        Value::One(odd.clone()),
        Value::Many(vec![odd, "".into(), "UA".into()]),
        Value::AllBut(vec!["AA".into()]),
        Value::Holds("N7".into()),
        Value::Range("over 120".into()),
    ];
    for value in held {
        let text = value.as_text();
        assert!(!text.contains('\n'), "{text}");
        assert_eq!(Value::of_text(&text), Some(value));
    }
    assert_eq!(Value::of_text("sooner\tx"), None);
}
