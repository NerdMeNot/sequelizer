//! Completion scenarios, cursor marked with `|`.

use sequelizer_context::{Catalog, Column, Name, Reference, Table, TableKind};
use sequelizer_sql::{CompletionKind, Completions, Dialect, complete};

const PATH: &[&str] = &["public"];

/// Helpers, test-only.
#[cfg(test)]
mod help {
    use super::*;

    pub fn shop() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "bigint"),
                    Column::new("status", "text"),
                    Column::new("total", "numeric(12,2)"),
                    Column::new("created_at", "timestamptz"),
                ],
            )
            .with_references(vec![Reference::new(
                &["customer_id"],
                Name::new("public", "customers"),
                &["id"],
            )])
            .with_uses(900),
            Table::new(
                Name::new("public", "customers"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("email", "text"),
                    Column::new("region", "text"),
                ],
            )
            .with_uses(400),
            Table::new(
                Name::new("public", "order_items"),
                vec![
                    Column::new("order_id", "bigint"),
                    Column::new("sku", "text"),
                    Column::new("qty", "int"),
                ],
            )
            .with_references(vec![Reference::new(
                &["order_id"],
                Name::new("public", "orders"),
                &["id"],
            )]),
            Table::new(
                Name::new("public", "carriers"),
                vec![Column::new("id", "int")],
            ),
            Table::new(
                Name::new("billing", "payments"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("order_id", "bigint"),
                    Column::new("amount", "numeric"),
                ],
            )
            .with_references(vec![Reference::new(
                &["order_id"],
                Name::new("public", "orders"),
                &["id"],
            )]),
            Table::new(
                Name::new("public", "Audit Log"),
                vec![
                    Column::new("Event", "text"),
                    Column::new("at", "timestamptz"),
                ],
            ),
        ])
    }

    /// Completes at the `|` in `marked`.
    pub fn at(marked: &str) -> (String, Completions) {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let found = complete(Dialect::Postgres, &text, offset, &shop(), PATH, 50);
        (text, found)
    }

    pub fn labels(marked: &str) -> Vec<String> {
        at(marked)
            .1
            .items
            .iter()
            .map(|c| c.label.to_string())
            .collect()
    }

    pub fn first(marked: &str, n: usize) -> Vec<String> {
        labels(marked).into_iter().take(n).collect()
    }
}

use help::*;

#[test]
fn columns_of_an_alias() {
    let found = labels("SELECT o.| FROM public.orders o");
    assert_eq!(
        found,
        ["created_at", "customer_id", "id", "status", "total"]
    );
    assert_eq!(first("SELECT o.cid| FROM orders o", 1), ["customer_id"]);
}

#[test]
fn the_word_typed_is_what_gets_replaced() {
    let (text, found) = at("SELECT o.sta|tus FROM orders o");
    assert_eq!(&text[found.replace.clone()], "status");
    assert_eq!(found.items.first().map(|c| &*c.label), Some("status"));
    let (_, empty) = at("SELECT o.| FROM orders o");
    assert!(empty.replace.is_empty());
}

#[test]
fn columns_of_every_table_in_scope_qualified_when_ambiguous() {
    let found = labels("SELECT | FROM orders o JOIN customers c ON c.id = o.customer_id");
    assert!(found.contains(&"o.id".to_owned()));
    assert!(found.contains(&"c.id".to_owned()));
    assert!(found.contains(&"email".to_owned()));
    assert!(found.contains(&"status".to_owned()));
    assert!(!found.contains(&"id".to_owned()));
    // Columns come before functions and keywords.
    let kinds: Vec<CompletionKind> = at("SELECT | FROM orders o")
        .1
        .items
        .iter()
        .map(|c| c.kind)
        .collect();
    let last_column = kinds
        .iter()
        .rposition(|k| *k == CompletionKind::Column)
        .unwrap();
    let first_function = kinds
        .iter()
        .position(|k| *k == CompletionKind::Function)
        .unwrap();
    assert!(last_column < first_function);
}

#[test]
fn tables_after_from() {
    assert_eq!(first("SELECT * FROM ord|", 2), ["orders", "order_items"]);
    let found = labels("SELECT * FROM |");
    assert!(
        found.contains(&"billing.payments".to_owned()),
        "other schemas, qualified"
    );
    assert!(found.contains(&"billing".to_owned()), "schemas too");
    assert_eq!(
        found.first().map(String::as_str),
        Some("orders"),
        "most used first"
    );
}

#[test]
fn joining_offers_foreign_keys_first() {
    let (_, found) = at("SELECT * FROM orders o JOIN |");
    let top = found.items.first().unwrap();
    assert_eq!(top.kind, CompletionKind::Join);
    let joins: Vec<&str> = found
        .items
        .iter()
        .filter(|c| c.kind == CompletionKind::Join)
        .map(|c| &*c.insert)
        .collect();
    assert!(
        joins.contains(&"customers c ON c.id = o.customer_id"),
        "{joins:?}"
    );
    assert!(
        joins.contains(&"order_items oi ON oi.order_id = o.id"),
        "{joins:?}"
    );
    assert!(
        joins.contains(&"billing.payments p ON p.order_id = o.id"),
        "{joins:?}"
    );
    let carriers = found
        .items
        .iter()
        .position(|c| &*c.label == "carriers")
        .unwrap();
    let customers = found
        .items
        .iter()
        .position(|c| &*c.label == "customers")
        .unwrap();
    assert!(customers < carriers, "related tables before unrelated ones");
}

#[test]
fn join_aliases_never_clash() {
    let (_, found) = at("SELECT * FROM orders c JOIN |");
    assert!(
        found
            .items
            .iter()
            .any(|c| &*c.insert == "customers c2 ON c2.id = c.customer_id"),
        "{:?}",
        found.items.iter().map(|c| &c.insert).collect::<Vec<_>>()
    );
}

#[test]
fn on_suggests_the_join_condition() {
    let found = labels("SELECT * FROM orders o JOIN customers c ON |");
    assert_eq!(
        found.first().map(String::as_str),
        Some("c.id = o.customer_id")
    );
}

#[test]
fn cte_columns_are_known() {
    let found = labels(
        "WITH recent AS (SELECT id, total AS amount, count(*) n FROM orders) SELECT | FROM recent",
    );
    for c in ["id", "amount", "n"] {
        assert!(found.contains(&c.to_owned()), "{c} in {found:?}");
    }
    let star = labels("WITH r AS (SELECT * FROM customers) SELECT r.| FROM r");
    assert_eq!(star, ["email", "id", "region"]);
    let declared = labels("WITH r (a, b) AS (SELECT 1, 2) SELECT | FROM r");
    assert!(declared.contains(&"a".to_owned()) && declared.contains(&"b".to_owned()));
    assert!(
        labels("WITH recent AS (SELECT id FROM orders) SELECT * FROM rec|")
            .contains(&"recent".to_owned())
    );
}

#[test]
fn subqueries_have_their_own_scope() {
    let inner = labels("SELECT * FROM orders o WHERE o.customer_id IN (SELECT | FROM customers c)");
    assert!(inner.contains(&"email".to_owned()));
    // The outer query's table is still reachable, qualified.
    assert!(inner.contains(&"o.status".to_owned()));
    let derived = labels("SELECT t.| FROM (SELECT id, sku AS code FROM order_items) t");
    assert_eq!(derived, ["code", "id"]);
}

#[test]
fn quoted_names_are_found_and_inserted_quoted() {
    let (_, found) = at("SELECT * FROM Aud|");
    let log = found
        .items
        .iter()
        .find(|c| &*c.label == "Audit Log")
        .unwrap();
    assert_eq!(&*log.insert, "\"Audit Log\"");
    let cols = at("SELECT a.| FROM \"Audit Log\" a").1;
    let event = cols.items.iter().find(|c| &*c.label == "Event").unwrap();
    assert_eq!(&*event.insert, "\"Event\"");
    let (text, partial) = at("SELECT * FROM \"Aud|");
    assert_eq!(&text[partial.replace.clone()], "\"Aud");
    assert_eq!(
        partial.items.first().map(|c| &*c.insert),
        Some("\"Audit Log\"")
    );
}

#[test]
fn a_schema_qualifier_lists_its_tables() {
    assert_eq!(labels("SELECT * FROM billing.|"), ["payments"]);
    assert_eq!(
        labels("SELECT billing.payments.| FROM billing.payments"),
        ["amount", "id", "order_id"]
    );
}

#[test]
fn update_set_offers_the_target_columns() {
    let found = labels("UPDATE orders SET |");
    assert_eq!(
        &found[..5],
        ["created_at", "customer_id", "id", "status", "total"]
    );
    assert_eq!(first("UPDATE orders SET status = 'x', tot|", 1), ["total"]);
}

#[test]
fn insert_column_lists_skip_what_is_listed() {
    let found = labels("INSERT INTO orders (id, |");
    assert!(!found.contains(&"id".to_owned()));
    assert!(found.contains(&"status".to_owned()));
    assert!(
        found.iter().all(|l| !l.contains('(')),
        "columns only: {found:?}"
    );
}

#[test]
fn keywords_at_the_start_match_the_typed_case() {
    let upper = labels("|");
    assert!(upper.contains(&"SELECT".to_owned()));
    assert_eq!(first("sel|", 1), ["select"]);
    assert_eq!(first("SEL|", 1), ["SELECT"]);
    assert_eq!(
        first("select * from orders o |", 1)
            .first()
            .map(|s| s.chars().all(|c| !c.is_ascii_uppercase())),
        Some(true)
    );
    assert!(labels("SELECT * FROM orders o |").contains(&"WHERE".to_owned()));
    assert!(
        labels("SELECT * FROM orders o JOIN customers c |")
            .first()
            .is_some_and(|k| k == "ON" || k == "USING")
    );
}

#[test]
fn nothing_inside_strings_comments_or_numbers() {
    for marked in [
        "SELECT 'ord|",
        "SELECT 'x' -- ord|",
        "SELECT /* ord|",
        "SELECT 12|",
        "SELECT $$ ord|",
    ] {
        assert!(at(marked).1.items.is_empty(), "{marked}");
    }
}

#[test]
fn only_the_statement_at_the_cursor_counts() {
    let found = labels("SELECT * FROM customers c;\nSELECT c.| FROM orders c");
    assert_eq!(
        found,
        ["created_at", "customer_id", "id", "status", "total"]
    );
    let next = labels("SELECT * FROM orders o;\n|");
    assert!(next.contains(&"SELECT".to_owned()));
}

#[test]
fn a_large_catalog_and_script_still_complete() {
    let tables: Vec<Table> = (0..2_000)
        .map(|i| {
            let columns = (0..20)
                .map(|c| Column::new(&format!("col_{c}"), "text"))
                .collect();
            Table::new(
                Name::new(
                    if i % 4 == 0 { "archive" } else { "public" },
                    &format!("table_{i:04}"),
                ),
                columns,
            )
            .with_references(vec![Reference::new(
                &["col_0"],
                Name::new("public", &format!("table_{:04}", (i + 1) % 2_000)),
                &["col_1"],
            )])
        })
        .collect();
    let catalog = Catalog::new(tables);
    let mut script = "SELECT col_1 FROM table_0001 WHERE col_2 = 'x';\n".repeat(1_000);
    script.push_str("SELECT * FROM table_0001 t JOIN table_00");
    let found = complete(Dialect::Postgres, &script, script.len(), &catalog, PATH, 50);
    assert_eq!(found.items.len(), 50);
    assert_eq!(
        found.items.first().map(|c| c.kind),
        Some(CompletionKind::Join)
    );
    assert!(script.len() > 45_000);
}

/// A view is offered as one, by its name and by its columns.
#[test]
fn views_are_completed_beside_tables() {
    let view = |name: &str, kind: TableKind| {
        let columns = vec![
            Column::new("day", "date"),
            Column::new("revenue", "numeric"),
        ];
        Table::new(Name::new("public", name), columns).with_kind(kind)
    };
    let catalog = Catalog::new(vec![
        view("daily_orders", TableKind::View),
        view("daily_kept", TableKind::Kept),
        view("daily_rows", TableKind::Table),
    ]);
    let at = |sql: &str| {
        let found = complete(Dialect::Postgres, sql, sql.len(), &catalog, PATH, 20);
        let items = found.items.into_iter();
        items.map(|c| (c.label, c.kind)).collect::<Vec<_>>()
    };
    let named = at("SELECT * FROM daily");
    for (name, kind) in [
        ("daily_orders", CompletionKind::View),
        ("daily_kept", CompletionKind::View),
        ("daily_rows", CompletionKind::Table),
    ] {
        assert!(named.contains(&(name.into(), kind)), "{named:?}");
    }
    let columns = at("SELECT * FROM daily_orders d WHERE d.rev");
    assert_eq!(
        columns.first().unwrap(),
        &("revenue".into(), CompletionKind::Column)
    );
}
