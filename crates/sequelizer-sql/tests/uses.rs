//! Which tables a statement reads.

use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_sql::{Dialect, tables_in};

fn read(sql: &str) -> Vec<String> {
    let table = |schema, name| {
        Table::new(
            Name::new(schema, name),
            vec![Column::new("id", "bigint"), Column::new("at", "date")],
        )
    };
    let catalog = Catalog::new(vec![
        table("public", "orders"),
        table("public", "customers"),
        table("sales", "refunds"),
        table("sales", "orders"),
    ]);
    tables_in(Dialect::Postgres, sql, &catalog, &["public"])
        .iter()
        .map(|name| format!("{}.{}", name.schema, name.table))
        .collect()
}

#[test]
fn joins_subqueries_and_unions_are_read_each_table_once() {
    assert_eq!(
        read(
            "SELECT * FROM orders o JOIN sales.refunds r ON r.id = o.id
             WHERE o.id IN (SELECT id FROM customers) AND r.at >= :since
             UNION ALL SELECT * FROM sales.refunds"
        ),
        ["public.customers", "public.orders", "sales.refunds"]
    );
    assert_eq!(
        read("SELECT (SELECT count(*) FROM (SELECT 1 FROM sales.refunds) x)"),
        ["sales.refunds"]
    );
}

#[test]
fn a_name_a_with_defines_is_not_the_table_called_the_same() {
    // Only what defines it is read.
    assert_eq!(
        read("WITH orders AS (SELECT * FROM sales.refunds) SELECT * FROM orders"),
        ["sales.refunds"]
    );
    // Seen from a subquery, and by the query defined after it.
    assert_eq!(
        read(
            "WITH orders AS (SELECT 1 AS id), n AS (SELECT * FROM orders)
             SELECT * FROM n WHERE id IN (SELECT id FROM orders)"
        ),
        Vec::<String>::new()
    );
    // Defining it reads the table, unless the WITH is recursive.
    assert_eq!(
        read("WITH orders AS (SELECT * FROM orders WHERE id > 1) SELECT * FROM orders"),
        ["public.orders"]
    );
    assert_eq!(
        read(
            "WITH RECURSIVE orders AS (SELECT 1 AS id UNION ALL SELECT id + 1 FROM orders)
             SELECT * FROM orders"
        ),
        Vec::<String>::new()
    );
    // With its schema it is always the table.
    assert_eq!(
        read("WITH orders AS (SELECT 1 AS id) SELECT * FROM orders, sales.orders"),
        ["sales.orders"]
    );
}

#[test]
fn what_is_not_a_known_table_is_left_out() {
    assert_eq!(
        read("SELECT * FROM gone, generate_series(1, 3)"),
        Vec::<String>::new()
    );
    assert_eq!(read("not SQL at all (("), Vec::<String>::new());
    assert_eq!(read(""), Vec::<String>::new());
    assert_eq!(
        read("SELECT 'FROM orders' -- FROM customers"),
        Vec::<String>::new()
    );
}
