//! Blanks found, filled in and added, and what is refused.

use sequelizer_context::{Name, Reference};

use super::*;

const PG: Dialect = Dialect::Postgres;

fn catalog() -> Catalog {
    Catalog::new(vec![
        Table::new(
            Name::new("sales", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("order_id", "bigint"),
                Column::new("reason", "text"),
                Column::new("amount", "numeric(10,2)"),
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

fn found(sql: &str) -> Vec<(String, Option<String>)> {
    let catalog = catalog();
    blanks(PG, sql, &catalog, &["sales"])
        .into_iter()
        .map(|f| {
            let column = f
                .column
                .map(|(t, c)| format!("{}.{}", t.name.table, c.name));
            (f.name.into(), column)
        })
        .collect()
}

fn pair(name: &str, column: &str) -> (String, Option<String>) {
    (
        name.to_owned(),
        (!column.is_empty()).then(|| column.to_owned()),
    )
}

#[test]
fn each_blank_is_found_once_with_the_column_it_is_held_against() {
    let sql = "SELECT count(*) FROM refunds r JOIN orders o ON o.id = r.order_id
        WHERE r.refunded_at >= :since AND reason IN (:reason) AND :country = o.country
          AND r.amount BETWEEN :low AND :high AND r.refunded_at < :since + 7 LIMIT :n";
    assert_eq!(
        found(sql),
        [
            pair("since", "refunds.refunded_at"),
            pair("reason", "refunds.reason"),
            pair("country", "orders.country"),
            pair("low", "refunds.amount"),
            pair("high", "refunds.amount"),
            pair("n", ""),
        ]
    );
    let catalog = catalog();
    let all = blanks(PG, sql, &catalog, &["sales"]);
    assert!(all.last().is_some_and(|n| n.counts));
    assert!(all.get(1).is_some_and(|r| r.picks));
    assert!(all.first().is_some_and(|s| !s.picks));
}

#[test]
fn casts_strings_comments_and_slices_hold_no_blanks() {
    assert_eq!(
        found("SELECT ':a', x::date, y[1:n], $$ :b $$ -- :c\n /* :d */ FROM refunds"),
        []
    );
}

fn filled(sql: &str, given: &[(&str, Given<'_>)]) -> Result<String, Unfilled> {
    fill(PG, sql, |name| {
        given.iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
    })
}

#[test]
fn values_go_in_as_literals() {
    let sql = "SELECT 1 FROM refunds WHERE refunded_at >= :since AND reason = :r AND amount > :a";
    assert_eq!(
        filled(
            sql,
            &[
                ("since", Given::Day("2026-10-05")),
                ("r", Given::Text("it's")),
                ("a", Given::Number("-5")),
            ]
        )
        .as_deref(),
        Ok(
            "SELECT 1 FROM refunds WHERE refunded_at >= DATE '2026-10-05' \
             AND reason = 'it''s' AND amount > (-5)"
        )
    );
    assert_eq!(
        filled("SELECT :n", &[("n", Given::Number("1); DROP"))]),
        Err(Unfilled::NotANumber("n".into()))
    );
    assert_eq!(filled("SELECT :n", &[]), Err(Unfilled::Unknown("n".into())));
}

#[test]
fn an_empty_blank_lets_everything_through() {
    let nothing = [("r", Given::Nothing)];
    for (sql, wanted) in [
        (
            "SELECT 1 FROM t WHERE t.reason = :r AND a = 1",
            "SELECT 1 FROM t WHERE TRUE AND a = 1",
        ),
        (
            "SELECT 1 FROM t WHERE reason IN (:r) GROUP BY 1",
            "SELECT 1 FROM t WHERE TRUE GROUP BY 1",
        ),
        (
            "SELECT 1 FROM t WHERE (:r IS NULL OR reason = :r)",
            "SELECT 1 FROM t WHERE (NULL IS NULL OR TRUE)",
        ),
    ] {
        assert_eq!(filled(sql, &nothing).as_deref(), Ok(wanted));
    }
}

#[test]
fn an_empty_blank_is_refused_where_it_would_change_the_meaning() {
    for sql in [
        "SELECT 1 FROM t WHERE NOT reason = :r",
        "SELECT 1 FROM t WHERE NOT (reason = :r AND a = 1)",
        "SELECT 1 FROM t WHERE NOT EXISTS (SELECT 1 FROM u WHERE reason = :r)",
        "SELECT 1 FROM t WHERE a + reason = :r",
        "SELECT 1 FROM t WHERE reason = :r || 'x'",
        "SELECT 1 FROM t LIMIT :r",
    ] {
        assert_eq!(
            filled(sql, &[("r", Given::Nothing)]),
            Err(Unfilled::Needed("r".into())),
            "{sql}"
        );
    }
}

#[test]
fn several_values_become_a_list_or_are_refused() {
    let two: [Box<str>; 2] = ["damaged".into(), "late".into()];
    let given = [("r", Given::Each(&two))];
    for (sql, wanted) in [
        (
            "x WHERE reason = :r",
            "x WHERE reason IN ('damaged', 'late')",
        ),
        (
            "x WHERE reason <> :r",
            "x WHERE reason NOT IN ('damaged', 'late')",
        ),
        (
            "x WHERE reason NOT IN (:r)",
            "x WHERE reason NOT IN ('damaged', 'late')",
        ),
    ] {
        assert_eq!(filled(sql, &given).as_deref(), Ok(wanted));
    }
    assert_eq!(
        filled("x WHERE amount > :r", &given),
        Err(Unfilled::OnlyOne("r".into()))
    );
}

#[test]
fn written_values_can_be_asked_for_instead() {
    let sql = "SELECT 1 FROM refunds WHERE refunded_at >= DATE '2026-12-01' \
               AND refunded_at >= '2025-01-01' AND reason = 'late' AND amount > 5 LIMIT 10";
    let catalog = catalog();
    let changes = could_change(PG, sql, &catalog, &["sales"]);
    assert_eq!(
        with_names(sql, &changes),
        "SELECT 1 FROM refunds WHERE refunded_at >= :since \
         AND refunded_at >= :since_2 AND reason = :reason AND amount > :at_least LIMIT 10"
    );
}

#[test]
fn a_condition_is_added_where_it_belongs() {
    for (sql, wanted) in [
        ("SELECT 1 FROM t", Some("SELECT 1 FROM t\nWHERE c")),
        ("SELECT 1 FROM t;", Some("SELECT 1 FROM t\nWHERE c;")),
        (
            "SELECT 1 FROM t WHERE a OR b GROUP BY 1",
            Some("SELECT 1 FROM t WHERE (a OR b)\n  AND c GROUP BY 1"),
        ),
        (
            "WITH x AS (SELECT 1 FROM u WHERE z) SELECT 1 FROM x ORDER BY 1",
            Some("WITH x AS (SELECT 1 FROM u WHERE z) SELECT 1 FROM x\nWHERE c ORDER BY 1"),
        ),
        ("SELECT 1 FROM t UNION SELECT 2 FROM u", None),
        ("SELECT 1", None),
        ("DELETE FROM t", None),
    ] {
        assert_eq!(narrowed(PG, sql, "c").as_deref(), wanted, "{sql}");
    }
}

#[test]
fn only_the_querys_own_tables_can_be_narrowed() {
    let catalog = catalog();
    let of = |sql: &str| -> Vec<String> {
        reads(PG, sql, &catalog, &["sales"])
            .into_iter()
            .map(|r| format!("{}:{}", r.handle, r.table.name.table))
            .collect()
    };
    assert_eq!(
        of("SELECT 1 FROM refunds r JOIN orders ON true WHERE 1 IN (SELECT 1 FROM refunds z)"),
        ["r:refunds", "orders:orders"]
    );
    assert_eq!(
        of("WITH refunds AS (SELECT 1) SELECT * FROM refunds"),
        Vec::<String>::new()
    );
    assert_eq!(
        of("SELECT 1 FROM refunds UNION SELECT 1 FROM orders"),
        Vec::<String>::new()
    );
}

#[test]
fn a_literal_names_the_column_it_is_held_against() {
    let catalog = catalog();
    let of = |sql: &str, value: &str| {
        held_against(PG, sql, value, &catalog, &["sales"])
            .map(|(table, column)| format!("{}.{}", table.name, column.name))
    };
    let sql = "SELECT count(*) FROM refunds r JOIN orders o ON o.id = r.order_id \
               WHERE r.refunded_at >= DATE '2026-11-01' AND r.refunded_at < '2026-12-01' \
               AND o.country = 'NO'";
    assert_eq!(of(sql, "2026-11-01").unwrap(), "sales.refunds.refunded_at");
    assert_eq!(of(sql, "2026-12-01").unwrap(), "sales.refunds.refunded_at");
    assert_eq!(of(sql, "NO").unwrap(), "sales.orders.country");
    assert_eq!(of(sql, "SE"), None);
}

#[test]
fn a_stretch_of_days_holds_both_its_ends() {
    let given = |_: &str| Some(Given::Within(Some("2013-01-01"), "2014-01-01"));
    let filled = |sql: &str| fill(Dialect::Postgres, sql, given);
    for (sql, wanted) in [
        (
            "SELECT 1 FROM r WHERE r.at >= :time AND x",
            "SELECT 1 FROM r WHERE (r.at >= DATE '2013-01-01' AND r.at < DATE '2014-01-01') AND x",
        ),
        (
            "SELECT 1 FROM r WHERE at = :time",
            "SELECT 1 FROM r WHERE (at >= DATE '2013-01-01' AND at < DATE '2014-01-01')",
        ),
        (
            "SELECT 1 FROM r WHERE at <= :time",
            "SELECT 1 FROM r WHERE at < DATE '2014-01-01'",
        ),
    ] {
        assert_eq!(filled(sql).as_deref(), Ok(wanted));
    }
    // Half a stretch is never put in as if it were the whole.
    for sql in [
        "SELECT 1 FROM r WHERE :time <= at",
        "SELECT 1 FROM r WHERE at <> :time",
        "SELECT 1 FROM r WHERE at BETWEEN :time AND now()",
    ] {
        assert_eq!(filled(sql), Err(Unfilled::OnlyOne("time".into())));
    }
}

/// Only the end of a longer expression is beside the blank: written over by
/// itself, the filter would quietly ask for something else.
#[test]
fn a_range_never_takes_the_end_of_an_expression_for_a_column() {
    let two: [Box<str>; 2] = ["1".into(), "2".into()];
    let within = Given::Within(Some("2013-01-01"), "2014-01-01");
    let between = Given::Between(Some(("1", true)), Some(("9", true)));
    for value in [within, between, Given::Holds("x"), Given::AllBut(&two)] {
        for sql in [
            "SELECT 1 FROM r WHERE a - b = :x",
            "SELECT 1 FROM r WHERE a || b = :x",
            "SELECT 1 FROM r WHERE b = :x + 1",
        ] {
            assert!(fill(PG, sql, |_| Some(value)).is_err(), "{sql} {value:?}");
        }
        for sql in [
            "SELECT 1 FROM r WHERE b = :x",
            "SELECT 1 FROM r WHERE (r.b = :x) AND NOT c = 1",
            "SELECT b = :x, 1 FROM r",
        ] {
            assert!(fill(PG, sql, |_| Some(value)).is_ok(), "{sql} {value:?}");
        }
    }
    // Picked ones go in the place of the operator alone.
    let picked = fill(PG, "SELECT 1 WHERE a - b = :x", |_| Some(Given::Each(&two)));
    assert!(picked.unwrap().contains("a - b IN ("));
}

#[test]
fn blanks_go_back_where_they_were_in_sql_changed_since() {
    let sql = "SELECT count(*) FROM r WHERE at >= :since AND shop = :shop AND kind = :kind \
               AND (x IN (:x) OR y > :least)";
    let given = |name: &str| {
        Some(match name {
            "since" => Given::Within(Some("2013-01-01"), "2014-01-01"),
            "least" => Given::Number("4"),
            _ => Given::Nothing,
        })
    };
    let (filled, places) = fill_noting(Dialect::Postgres, sql, given).unwrap();
    let back = |text: &str| {
        let (sql, lost) = with_blanks_back(Dialect::Postgres, text, &places);
        (sql, lost.join(","))
    };
    assert_eq!(back(&filled), (sql.to_owned(), String::new()));
    // Set out another way, with more in it.
    let changed = filled
        .replace("count(*)", "shop, count(*)")
        .replace(" WHERE ", "\n where ")
        + " GROUP BY 1";
    let wanted = sql
        .replace("count(*)", "shop, count(*)")
        .replace(" WHERE ", "\n where ")
        + " GROUP BY 1";
    assert_eq!(back(&changed), (wanted, String::new()));
    // A value changed by hand is no longer the filter's: it is said.
    let (_, lost) = back(&filled.replace("2013-01-01", "2012-01-01"));
    assert_eq!(lost, "since");
    // One of two empty filters taken out: which is left can't be told.
    let (_, lost) = back(&filled.replacen(" AND TRUE", "", 1));
    assert!(lost.contains("shop") && lost.contains("kind"), "{lost}");
}

#[test]
fn values_can_be_left_out() {
    let out: Vec<Box<str>> = vec!["late".into(), "o'k".into()];
    let filled = |sql: &str| fill(PG, sql, |_| Some(Given::AllBut(&out)));
    // A row with no reason isn't late either.
    assert_eq!(
        filled("SELECT 1 FROM r WHERE r.reason = :why").unwrap(),
        "SELECT 1 FROM r WHERE (r.reason IS NULL OR r.reason NOT IN ('late', 'o''k'))"
    );
    assert_eq!(
        filled("SELECT 1 FROM r WHERE reason <> :why").unwrap(),
        "SELECT 1 FROM r WHERE reason IN ('late', 'o''k')"
    );
    assert_eq!(
        filled("SELECT :why"),
        Err(Unfilled::NotLeftOut("why".into()))
    );
}

#[test]
fn part_of_a_text_and_a_range_are_held_to() {
    let holds = |sql: &str| fill(PG, sql, |_| Some(Given::Holds("o'k%")));
    let sql = holds("SELECT 1 FROM r WHERE r.reason = :why AND r.id > 1").unwrap();
    assert!(sql.contains("r.reason") && sql.contains("o''k"), "{sql}");
    assert!(
        !sql.contains("= :why") && sql.ends_with(" AND r.id > 1"),
        "{sql}"
    );
    let not = holds("SELECT 1 FROM r WHERE reason <> :why").unwrap();
    assert!(not.contains("WHERE NOT ("), "{not}");

    let between = |low, high| {
        let sql = "SELECT 1 FROM r WHERE delay = :late OR TRUE";
        fill(PG, sql, |_| Some(Given::Between(low, high)))
    };
    assert_eq!(
        between(Some(("-10", true)), Some(("50", false))).unwrap(),
        "SELECT 1 FROM r WHERE (delay >= (-10) AND delay < 50) OR TRUE"
    );
    assert_eq!(
        between(Some(("100", false)), None).unwrap(),
        "SELECT 1 FROM r WHERE (delay > 100) OR TRUE"
    );
    // A range is numbers and nothing else.
    assert_eq!(
        between(Some(("1; DROP", true)), None),
        Err(Unfilled::NotANumber("late".into()))
    );
    assert_eq!(between(None, None), Err(Unfilled::Needed("late".into())));
    // Where nothing is compared, there is nothing to hold.
    assert_eq!(holds("SELECT :why"), Err(Unfilled::OnlyOne("why".into())));
}
