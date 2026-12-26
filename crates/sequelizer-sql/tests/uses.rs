//! Which tables a statement reads.

use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_sql::{Dialect, absent, called_after, changed_table, tables_in};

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
fn a_query_is_called_after_its_tables_in_the_order_it_names_them() {
    let catalog = Catalog::new(
        ["airlines", "airports", "flights", "Odd Name"]
            .map(|name| Table::new(Name::new("public", name), vec![Column::new("id", "int")]))
            .into(),
    );
    let called = |sql| called_after(Dialect::Postgres, sql, &catalog, &["public"]);
    assert_eq!(called("SELECT 1"), None);
    assert_eq!(called("SELECT * FROM nowhere"), None);
    assert_eq!(called("SELECT * FROM FLIGHTS").as_deref(), Some("flights"));
    assert_eq!(
        called("SELECT * FROM public.\"Odd Name\"").as_deref(),
        Some("Odd Name")
    );
    assert_eq!(
        called("SELECT airlines.id FROM public.flights JOIN airlines ON airlines.id = flights.id")
            .as_deref(),
        Some("flights, airlines")
    );
    assert_eq!(
        called("SELECT * FROM flights, airports, airlines").as_deref(),
        Some("flights +2")
    );
    assert_eq!(
        called("UPDATE flights SET id = 1").as_deref(),
        Some("flights")
    );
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

#[test]
fn what_another_environment_has_and_this_one_lacks_is_named() {
    let table = |name: &str, columns: &[&str]| {
        let columns = columns.iter().map(|c| Column::new(c, "text")).collect();
        Table::new(Name::new("sales", name), columns)
    };
    let here = Catalog::new(vec![table("refunds", &["id", "status"])]);
    let there = Catalog::new(vec![
        table("refunds", &["id", "status", "approved_by"]),
        table("staff", &["id"]),
    ]);
    let gone = |sql: &str| absent(Dialect::Postgres, sql, (&here, &there), &["public"]);
    let refunds = Name::new("sales", "refunds");
    assert_eq!(
        gone("SELECT id FROM sales.refunds r WHERE r.Approved_By IS NULL"),
        [(refunds, Some("approved_by".into()))]
    );
    assert_eq!(
        gone("SELECT id FROM sales.staff"),
        [(Name::new("sales", "staff"), None)]
    );
    // Only said of what it reads, never of words in a text.
    let quoted = gone("SELECT id FROM sales.refunds WHERE status = 'approved_by'");
    assert_eq!(quoted, Vec::new());
}

#[test]
fn the_table_a_statement_changes_is_the_one_it_names_first() {
    let changed = |sql| changed_table(Dialect::DuckDb, sql);
    for sql in [
        "UPDATE sales.orders SET total = 1 WHERE id IN (SELECT id FROM refunds)",
        "INSERT INTO sales.orders SELECT * FROM refunds",
        "DELETE FROM sales.orders USING refunds r WHERE r.id = orders.id",
        "MERGE INTO sales.orders o USING refunds r ON r.id = o.id WHEN MATCHED THEN DELETE",
        "WITH late AS (SELECT id FROM refunds) UPDATE sales.\"orders\" SET total = 1",
    ] {
        assert_eq!(changed(sql).as_deref(), Some("sales.orders"), "{sql}");
    }
    assert_eq!(changed("SELECT * FROM sales.orders"), None);
    assert_eq!(changed("SELECT 'update sales.orders'"), None);
    assert_eq!(changed(""), None);
}
