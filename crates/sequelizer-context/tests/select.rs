//! Choosing tables for a question, through the public API only.

use sequelizer_context::{Budget, Catalog, Column, Name, Reference, Table, select};

/// A small slice of the storyboard's prod-orders database.
fn shop() -> Catalog {
    let customers = Name::new("public", "customers");
    let orders = Name::new("public", "orders");
    let payments = Name::new("billing", "payments");
    Catalog::new(vec![
        Table::new(
            orders.clone(),
            vec![
                Column::new("id", "bigint"),
                Column::new("customer_id", "bigint"),
                Column::new("status", "text"),
                Column::new("placed_at", "timestamptz"),
            ],
        )
        .with_comment("One row per checkout")
        .with_rows(48_200_000)
        .with_references(vec![Reference::new(
            &["customer_id"],
            customers.clone(),
            &["id"],
        )])
        .with_uses(9_000),
        Table::new(
            Name::new("public", "order_items"),
            vec![
                Column::new("order_id", "bigint"),
                Column::new("variant_id", "bigint"),
                Column::new("price", "numeric").with_comment("unit price in cents"),
            ],
        )
        .with_comment("Line items of an order")
        .with_rows(131_000_000)
        .with_references(vec![Reference::new(&["order_id"], orders.clone(), &["id"])])
        .with_uses(4_000),
        Table::new(
            customers,
            vec![
                Column::new("id", "bigint"),
                Column::new("email", "citext"),
                Column::new("country", "char(2)"),
            ],
        )
        .with_comment("Customer accounts")
        .with_rows(3_100_000)
        .with_uses(2_500),
        Table::new(
            payments,
            vec![
                Column::new("id", "bigint"),
                Column::new("order_id", "bigint"),
                Column::new("amount", "numeric").with_comment("revenue, in cents"),
            ],
        )
        .with_comment("Card and wallet payments")
        .with_rows(51_000_000)
        .with_references(vec![Reference::new(&["order_id"], orders, &["id"])])
        .with_uses(3_000),
        Table::new(
            Name::new("public", "carriers"),
            vec![Column::new("id", "int"), Column::new("name", "text")],
        )
        .with_rows(120),
    ])
}

fn names(selection: &sequelizer_context::Selection<'_>) -> Vec<String> {
    selection
        .tables
        .iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn the_tables_a_question_names_come_first() {
    let catalog = shop();
    let picked = select(
        &catalog,
        "Cancelled orders by customer country",
        Budget::default(),
    );
    let names = names(&picked);
    assert_eq!(names.first().map(String::as_str), Some("public.orders"));
    assert!(names.iter().any(|n| n == "public.customers"));
    assert!(!picked.fallback);
}

#[test]
fn a_joined_table_comes_along_through_its_foreign_key() {
    let catalog = shop();
    let picked = select(
        &catalog,
        "average line item price",
        Budget::default().with_max_tables(2),
    );
    assert_eq!(names(&picked), ["public.order_items", "public.orders"]);
}

#[test]
fn comments_find_what_names_do_not() {
    let catalog = shop();
    let picked = select(
        &catalog,
        "revenue last week",
        Budget::default().with_max_tables(1),
    );
    assert_eq!(names(&picked), ["billing.payments"]);
}

#[test]
fn the_text_never_exceeds_the_budget() {
    let catalog = shop();
    let picked = select(
        &catalog,
        "orders customers payments items",
        Budget::default().with_tokens(60),
    );
    assert!(picked.text.len() <= 60 * 4);
    assert!(picked.left_out > 0);
    assert_eq!(picked.tables.len() + picked.left_out, 4);
}

#[test]
fn no_match_falls_back_to_the_most_used_tables() {
    let catalog = shop();
    let picked = select(&catalog, "zzz", Budget::default().with_max_tables(2));
    assert!(picked.fallback);
    assert_eq!(
        names(&picked).first().map(String::as_str),
        Some("public.orders")
    );
}

#[test]
fn the_same_question_gives_the_same_text() {
    let catalog = shop();
    let a = select(&catalog, "orders by country", Budget::default());
    let b = select(&catalog, "orders by country", Budget::default());
    assert_eq!(a.text, b.text);
}

#[test]
fn an_empty_catalog_gives_an_empty_selection() {
    let catalog = Catalog::new(Vec::new());
    let picked = select(&catalog, "orders", Budget::default());
    assert!(picked.tables.is_empty() && picked.text.is_empty());
}

#[test]
fn names_reach_across_databases_only_when_the_engine_does() {
    let local = Name::new("public", "orders");
    let across = Name::new("public", "orders").with_database("sales");
    assert_eq!(local.to_string(), "public.orders");
    assert_eq!(across.to_string(), "sales.public.orders");
    assert_ne!(local, across);

    // Unqualified names sort first, then by database, schema and table, so
    // lookups by name stay a binary search.
    let catalog = Catalog::new(vec![
        Table::new(Name::new("a", "z").with_database("sales"), vec![]),
        Table::new(Name::new("public", "orders"), vec![]),
        Table::new(across.clone(), vec![]),
    ]);
    let order: Vec<String> = catalog
        .tables()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(order, ["public.orders", "sales.a.z", "sales.public.orders"]);
    assert!(catalog.get(&across).is_some());
    assert!(
        catalog
            .get(&Name::new("public", "orders").with_database("other"))
            .is_none()
    );
}

#[test]
fn a_narrowed_catalog_keeps_only_what_it_may_read_and_no_way_out() {
    use sequelizer_context::{Catalog, Column, Name, Reference, Table};
    let orders = Table::new(
        Name::new("public", "orders"),
        vec![Column::new("id", "int"), Column::new("customer_id", "int")],
    )
    .with_references(vec![Reference::new(
        &["customer_id"],
        Name::new("crm", "customers"),
        &["id"],
    )]);
    let customers = Table::new(
        Name::new("crm", "customers"),
        vec![Column::new("id", "int")],
    );
    let all = Catalog::new(vec![orders, customers]);
    let narrowed = all.within(|name| &*name.schema == "public");
    assert_eq!(narrowed.len(), 1);
    let kept = narrowed.get(&Name::new("public", "orders")).unwrap();
    assert!(kept.references.is_empty(), "no way out to crm");
    assert_eq!(kept.columns.len(), 2);
    assert_eq!(all.len(), 2, "the whole catalog stays");
}
