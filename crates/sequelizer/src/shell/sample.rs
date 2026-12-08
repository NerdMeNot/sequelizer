//! What the editor works with before any connection is open: a scratch
//! statement and a small sample catalog, labelled as a sample in the status
//! bar.

use std::sync::Arc;

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::{Engine, Version};

use crate::editor::Source;

/// What the editor opens with until a connection is open.
pub const SAMPLE_SQL: &str = "-- A scratch editor. Cmd-enter runs the statement under the cursor\n\
-- (once a connection is open); ctrl-space shows completions.\n\
SELECT o.id, o.total, c.email\n\
FROM public.orders o\n\
JOIN public.customers c ON c.id = o.customer_id\n\
WHERE o.created_at > now() - interval '7 days'\n\
ORDER BY o.total DESC\n\
LIMIT 50;\n";

/// What the editor writes for until a connection is open: a sample
/// PostgreSQL 17 database. A real connection hands over its own
/// `Capabilities`, catalog and search path in the same shape.
pub fn sample_source() -> Source {
    Source {
        dialect: Engine::Postgres.capabilities(Version::new(17, 0)).dialect,
        catalog: Arc::new(sample_catalog()),
        search_path: vec!["public".into()],
    }
}

/// A small shop schema so completion has something to offer before any
/// connection exists. Labelled as a sample in the status bar.
fn sample_catalog() -> Catalog {
    let id = || Column::new("id", "bigint");
    Catalog::new(vec![
        Table::new(
            Name::new("public", "orders"),
            vec![
                id(),
                Column::new("customer_id", "bigint"),
                Column::new("status", "text"),
                Column::new("total", "numeric(12,2)").with_comment("in cents"),
                Column::new("created_at", "timestamptz"),
            ],
        )
        .with_rows(48_200_000)
        .with_references(vec![Reference::new(
            &["customer_id"],
            Name::new("public", "customers"),
            &["id"],
        )])
        .with_uses(40),
        Table::new(
            Name::new("public", "customers"),
            vec![
                id(),
                Column::new("email", "text"),
                Column::new("region", "text"),
            ],
        )
        .with_rows(1_200_000)
        .with_uses(25),
        Table::new(
            Name::new("public", "order_items"),
            vec![
                id(),
                Column::new("order_id", "bigint"),
                Column::new("sku", "text"),
                Column::new("quantity", "integer"),
            ],
        )
        .with_rows(130_000_000)
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("public", "orders"),
            &["id"],
        )]),
        Table::new(
            Name::new("billing", "payments"),
            vec![
                id(),
                Column::new("order_id", "bigint"),
                Column::new("amount", "numeric"),
            ],
        )
        .with_comment("Revenue: one row per captured payment")
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("public", "orders"),
            &["id"],
        )]),
    ])
}
