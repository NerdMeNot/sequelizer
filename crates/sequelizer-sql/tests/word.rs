//! The query that tries a team's word.

use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_sql::{Dialect, Trial, trial};

fn tried(word: &str) -> Option<Trial> {
    let table = |schema, name, columns: &[&str]| {
        let columns = columns.iter().map(|c| Column::new(c, "bigint")).collect();
        Table::new(Name::new(schema, name), columns)
    };
    let catalog = Catalog::new(vec![
        table("sales", "orders", &["id", "total", "paid_at"]).with_uses(9),
        table("sales", "shipments", &["id", "delivered_at", "promised_at"]),
        table("old", "orders", &["id", "total", "paid_at"]),
        table("sales", "Odd One", &["odd"]),
    ]);
    trial(Dialect::Postgres, word, &catalog)
}

fn sql(word: &str) -> String {
    tried(word).map_or_else(String::new, |trial| trial.sql().to_owned())
}

#[test]
fn a_measure_comes_to_one_figure() {
    assert_eq!(
        sql("sum(orders.total) where paid_at is not null"),
        "SELECT sum(orders.total) FROM sales.orders WHERE paid_at is not null"
    );
    assert_eq!(
        sql("SUM(old.orders.total)"),
        "SELECT SUM(old.orders.total) FROM old.orders"
    );
    // The most read of the tables that have the column.
    assert_eq!(sql("avg(total)"), "SELECT avg(total) FROM sales.orders");
    assert_eq!(sql("sum(odd)"), "SELECT sum(odd) FROM sales.\"Odd One\"");
    assert_eq!(sql("count(*) from x"), "SELECT count(*) from x");
    assert_eq!(
        sql("avg(extract(epoch from delivered_at)::numeric)"),
        "SELECT avg(extract(epoch from delivered_at)::numeric) FROM sales.shipments"
    );
}

#[test]
fn a_condition_keeps_some_rows() {
    let late = Trial::Rows {
        sql: "SELECT count(*) FROM sales.shipments WHERE shipments.delivered_at > \
              shipments.promised_at"
            .into(),
        table: "shipments".into(),
    };
    let word = "shipments.delivered_at > shipments.promised_at";
    assert_eq!(tried(word), Some(late.clone()));
    assert_eq!(tried(&format!("where {word}")), Some(late));
}

#[test]
fn a_word_about_no_one_table_isnt_tried() {
    for word in [
        "",
        "42",
        "orders.total > shipments.promised_at",
        "sum(nothing_here)",
        "count(*)",
        "total > :least",
        "where",
    ] {
        assert_eq!(tried(word), None, "{word}");
    }
}
