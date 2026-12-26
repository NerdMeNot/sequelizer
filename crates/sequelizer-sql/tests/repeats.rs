//! Totals a join counts more than once.

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_sql::{Dialect, repeats};

fn found(sql: &str) -> Vec<String> {
    let table = |name: &str, columns: &[&str], to: &[(&str, &str)]| {
        let columns = columns.iter().map(|c| Column::new(c, "bigint")).collect();
        Table {
            references: to
                .iter()
                .map(|(column, target)| {
                    Reference::new(&[column], Name::new("public", target), &["id"])
                })
                .collect(),
            ..Table::new(Name::new("public", name), columns)
        }
    };
    let catalog = Catalog::new(vec![
        table("customers", &["id", "credit"], &[]),
        table(
            "orders",
            &["id", "customer_id", "total"],
            &[("customer_id", "customers")],
        ),
        table("products", &["id", "price"], &[]),
        table(
            "lines",
            &["id", "order_id", "product_id", "quantity"],
            &[("order_id", "orders"), ("product_id", "products")],
        ),
    ]);
    repeats(Dialect::Postgres, sql, &catalog, &[], &["public"])
        .iter()
        .map(|r| format!("{}: {} by {}", r.figure, r.table.table, r.by.table))
        .collect()
}

#[test]
fn a_total_over_joined_lines_is_counted_once_a_line() {
    assert_eq!(
        found("SELECT round(sum(o.total), 2) FROM orders o JOIN lines l ON l.order_id = o.id"),
        ["sum(o.total): orders by lines"]
    );
    // However the sides are written, in brackets or in WHERE.
    assert_eq!(
        found("SELECT count(o.id) FROM orders o, lines l WHERE (o.id = l.order_id)"),
        ["count(o.id): orders by lines"]
    );
    // Named with their schema, and ended as people end them.
    assert_eq!(
        found(
            "SELECT sum(o.id) AS sales FROM public.orders o \
             JOIN public.lines l ON l.order_id = o.id"
        ),
        ["sum(o.id): orders by lines"]
    );
    // Two joins away.
    assert_eq!(
        found(
            "SELECT avg(credit) FROM customers c JOIN orders o ON o.customer_id = c.id
             JOIN lines l ON l.order_id = o.id"
        ),
        ["avg(credit): customers by orders"]
    );
}

#[test]
fn a_join_people_keep_counts_where_nothing_is_declared() {
    let table = |name: &str, columns: &[&str]| {
        let columns = columns.iter().map(|c| Column::new(c, "BIGINT")).collect();
        Table::new(Name::new("main", name), columns)
    };
    let catalog = Catalog::new(vec![
        table("orders", &["id", "total"]),
        table("lines", &["order_id", "quantity"]),
    ]);
    let said = |text: &str| {
        let facts = sequelizer_context::facts::read_table(text).unwrap();
        let known = [(Name::new("main", "lines"), facts)];
        let sql = "SELECT sum(o.total) FROM orders o JOIN lines l ON l.order_id = o.id";
        repeats(Dialect::DuckDb, sql, &catalog, &known, &["main"]).len()
    };
    assert_eq!(
        said("joins:\n  - column: order_id\n    to: main.orders.id\n"),
        1
    );
    // One line an order: nothing is counted twice.
    let alone = "per: order_id\njoins:\n  - column: order_id\n    to: main.orders.id\n";
    assert_eq!(said(alone), 0);
    // Known to join by something else.
    assert_eq!(
        said("joins:\n  - column: quantity\n    to: main.orders.id\n"),
        0
    );
}

#[test]
fn what_a_join_leaves_right_is_never_doubted() {
    for sql in [
        "SELECT sum(total) FROM orders",
        "SELECT c.id, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id GROUP BY 1",
        "SELECT sum(l.quantity * p.price) FROM lines l JOIN products p ON p.id = l.product_id",
        "SELECT count(DISTINCT o.id), max(o.total), count(*)
         FROM orders o JOIN lines l ON l.order_id = o.id",
        "SELECT sum(o.total) FROM orders o WHERE EXISTS
         (SELECT 1 FROM lines l WHERE l.order_id = o.id)",
        "WITH per AS (SELECT order_id, sum(quantity) AS n FROM lines GROUP BY 1)
         SELECT sum(o.total) FROM orders o JOIN per ON per.order_id = o.id",
        // A join no key declares isn't followed.
        "SELECT sum(o.total) FROM orders o JOIN lines l ON l.id = o.id",
        "SELECT sum(",
    ] {
        assert!(found(sql).is_empty(), "{sql}: {:?}", found(sql));
    }
}

#[test]
fn a_total_inside_a_query_of_its_own_is_judged_there() {
    assert_eq!(
        found(
            "SELECT * FROM (SELECT o.customer_id, sum(o.total) AS spent FROM orders o
             JOIN lines l ON l.order_id = o.id GROUP BY 1) AS each"
        ),
        ["sum(o.total): orders by lines"]
    );
}
