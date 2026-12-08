//! The local store, through its public API only.

use std::path::PathBuf;

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::Surface;
use sequelizer_store::{Actor, Audit, Error, Ran, Scope, Store};

const PROD: Scope<'static> = Scope {
    connection: "prod-orders",
    database: "orders",
};
const DEV: Scope<'static> = Scope {
    connection: "local",
    database: "orders_dev",
};

fn ran<'a>(scope: Scope<'a>, sql: &'a str) -> Ran<'a> {
    Ran {
        scope,
        sql,
        actor: Actor::Person,
        duration_ms: 9,
        rows: Some(4_812),
        error: None,
    }
}

/// A file in the system temp folder, removed when dropped.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("sequelizer-store-{}-{name}.db", std::process::id()));
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            std::fs::remove_file(path).ok();
        }
    }
}

#[test]
fn history_is_newest_first_and_kept_per_database() {
    let store = Store::open_in_memory().unwrap();
    store.record(&ran(PROD, "SELECT 1")).unwrap();
    store.record(&ran(PROD, "SELECT 2")).unwrap();
    store.record(&ran(DEV, "SELECT 3")).unwrap();
    let prod = store.history(PROD, None, 10).unwrap();
    let sql: Vec<&str> = prod.iter().map(|h| &*h.sql).collect();
    assert_eq!(sql, ["SELECT 2", "SELECT 1"]);
    assert_eq!(prod.first().unwrap().rows, Some(4_812));
}

#[test]
fn history_search_matches_word_prefixes() {
    let store = Store::open_in_memory().unwrap();
    store
        .record(&ran(
            PROD,
            "SELECT * FROM orders WHERE status = 'cancelled'",
        ))
        .unwrap();
    store
        .record(&ran(PROD, "SELECT count(*) FROM customers"))
        .unwrap();
    let hits = store.history(PROD, Some("ord cancel"), 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits.first().unwrap().sql.contains("cancelled"));
    assert_eq!(store.history(DEV, Some("orders"), 10).unwrap(), []);
}

#[test]
fn search_text_with_quotes_and_operators_is_safe() {
    let store = Store::open_in_memory().unwrap();
    store.record(&ran(PROD, "SELECT 'a\"b' -- NEAR")).unwrap();
    assert!(store.history(PROD, Some("\" OR NEAR( *"), 10).is_ok());
}

#[test]
fn the_audit_log_cannot_be_changed_or_deleted() {
    let file = TempFile::new("audit");
    let store = Store::open(&file.0).unwrap();
    let entry = Audit {
        scope: PROD,
        actor: Actor::Ai,
        surface: Surface::Work,
        sql: "UPDATE orders SET status = 'refunded' WHERE id = 48117703",
        question: Some("Refund order 48117703"),
        approved_by: Some("srini_rw"),
        outcome: "ok, 1 row",
    };
    store.audit(&entry).unwrap();
    let log = store.audit_log(PROD, 10).unwrap();
    assert_eq!(log.len(), 1);
    let first = log.first().unwrap();
    assert_eq!(first.actor, Actor::Ai);
    assert_eq!(first.approved_by.as_deref(), Some("srini_rw"));

    // Even with the file open directly, SQL cannot rewrite or remove the log.
    let raw = rusqlite::Connection::open(&file.0).unwrap();
    assert!(
        raw.execute("UPDATE audit SET outcome = 'nothing happened'", [])
            .is_err()
    );
    assert!(raw.execute("DELETE FROM audit", []).is_err());
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 1);
}

#[test]
fn table_memory_is_per_table_and_can_be_forgotten() {
    let store = Store::open_in_memory().unwrap();
    let payments = Name::new("billing", "payments");
    let id = store
        .remember(PROD, &payments, "amount is in cents")
        .unwrap();
    store
        .remember(PROD, &payments, "refunds are negative rows")
        .unwrap();
    assert_eq!(store.notes(PROD, &payments).unwrap().len(), 2);
    assert_eq!(store.notes(DEV, &payments).unwrap(), Vec::<Box<str>>::new());
    assert!(store.forget(id).unwrap());
    assert!(!store.forget(id).unwrap());
    let left = store.notes(PROD, &payments).unwrap();
    assert_eq!(
        left.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
        ["refunds are negative rows"]
    );
}

fn catalog() -> Catalog {
    Catalog::new(vec![
        Table::new(
            Name::new("public", "orders"),
            vec![
                Column::new("id", "bigint"),
                Column::new("customer_id", "bigint"),
                Column::new("total", "numeric").with_comment("in cents"),
            ],
        )
        .with_comment("One row per checkout")
        .with_rows(48_200_000)
        .with_references(vec![
            Reference::new(&["customer_id"], Name::new("public", "customers"), &["id"]),
            Reference::new(
                &["id", "total"],
                Name::new("audit", "totals"),
                &["order_id", "total"],
            ),
        ])
        .with_uses(9_000),
        Table::new(
            Name::new("public", "customers"),
            vec![Column::new("id", "bigint")],
        ),
    ])
}

#[test]
fn a_catalog_comes_back_exactly_as_saved() {
    let mut store = Store::open_in_memory().unwrap();
    assert!(store.load_catalog(PROD).unwrap().is_none());
    store.save_catalog(PROD, "v1", &catalog()).unwrap();
    let (fingerprint, loaded) = store.load_catalog(PROD).unwrap().unwrap();
    assert_eq!(&*fingerprint, "v1");
    assert_eq!(loaded, catalog());
}

#[test]
fn names_that_reach_across_databases_come_back_whole() {
    let mut store = Store::open_in_memory().unwrap();
    let sales = Name::new("public", "orders").with_database("sales");
    let catalog = Catalog::new(vec![
        // The same schema and table in two databases, and once unqualified.
        Table::new(sales.clone(), vec![Column::new("id", "number")]).with_references(vec![
            Reference::new(
                &["id"],
                Name::new("public", "orders").with_database("billing"),
                &["order_id"],
            ),
        ]),
        Table::new(
            Name::new("public", "orders").with_database("billing"),
            vec![Column::new("order_id", "number")],
        ),
        Table::new(Name::new("public", "orders"), vec![Column::new("x", "int")]),
    ]);
    store.save_catalog(PROD, "v1", &catalog).unwrap();
    let (_, loaded) = store.load_catalog(PROD).unwrap().unwrap();
    assert_eq!(loaded, catalog);
    assert_eq!(loaded.get(&sales).map(|t| t.columns.len()), Some(1));
}

#[test]
fn saving_again_replaces_the_old_catalog() {
    let mut store = Store::open_in_memory().unwrap();
    store.save_catalog(PROD, "v1", &catalog()).unwrap();
    let smaller = Catalog::new(vec![Table::new(Name::new("public", "carriers"), vec![])]);
    store.save_catalog(PROD, "v2", &smaller).unwrap();
    let (fingerprint, loaded) = store.load_catalog(PROD).unwrap().unwrap();
    assert_eq!(&*fingerprint, "v2");
    assert_eq!(loaded, smaller);
    assert!(store.load_catalog(DEV).unwrap().is_none());
}

#[test]
fn a_file_store_survives_reopening() {
    let file = TempFile::new("reopen");
    {
        let store = Store::open(&file.0).unwrap();
        store.record(&ran(PROD, "SELECT 1")).unwrap();
    }
    let store = Store::open(&file.0).unwrap();
    assert_eq!(store.history(PROD, None, 10).unwrap().len(), 1);
}

#[test]
fn a_file_from_a_newer_build_is_refused() {
    let file = TempFile::new("newer");
    drop(Store::open(&file.0).unwrap());
    {
        let raw = rusqlite::Connection::open(&file.0).unwrap();
        raw.pragma_update(None, "user_version", 99).unwrap();
    }
    match Store::open(&file.0) {
        Err(Error::TooNew { found: 99, .. }) => {}
        other => panic!("expected TooNew, got {other:?}"),
    }
}
