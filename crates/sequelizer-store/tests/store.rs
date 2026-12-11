//! The local store, through its public API only.

use std::path::PathBuf;

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::{
    AiAccess, Engine, Environment, ObjectKind, Route, SshKey, Surface, TlsMode,
};
use sequelizer_store::{Actor, Audit, ConnectionSettings, Error, Ran, Scope, Store};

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
    assert_eq!(store.history_count(PROD).unwrap(), 2);
    assert_eq!(store.history_count(DEV).unwrap(), 1);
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

fn settings(name: &str) -> ConnectionSettings<'_> {
    ConnectionSettings {
        name,
        engine: Engine::Postgres,
        host: "orders-db.internal",
        port: 5432,
        database: "orders",
        user: "app_readonly",
        tls: TlsMode::Verify,
        environment: Environment::Production,
        ai_access: AiAccess::SuggestOnly,
        route: None,
    }
}

#[test]
fn connections_are_saved_edited_listed_by_use_and_forgotten() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.connections().unwrap(), []);

    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let local = store
        .save_connection(
            None,
            &ConnectionSettings {
                host: "127.0.0.1",
                tls: TlsMode::Off,
                environment: Environment::Local,
                ai_access: AiAccess::Read,
                ..settings("local")
            },
        )
        .unwrap();

    // Never used: by name.
    let names: Vec<_> = store
        .connections()
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["local".into(), "prod-orders".into()]);

    // Used: first.
    store.connection_used(prod).unwrap();
    let all = store.connections().unwrap();
    assert_eq!(all[0].id, prod);
    assert!(all[0].last_used_at.is_some());
    assert_eq!(all[1].tls, TlsMode::Off);
    assert_eq!(all[1].environment, Environment::Local);

    // Edited in place, keeping its id.
    let again = store
        .save_connection(
            Some(local),
            &ConnectionSettings {
                port: 5433,
                ..settings("local")
            },
        )
        .unwrap();
    assert_eq!(again, local);
    let edited = store
        .connections()
        .unwrap()
        .into_iter()
        .find(|c| c.id == local)
        .unwrap();
    assert_eq!(
        (edited.port, edited.environment),
        (5433, Environment::Production)
    );

    assert!(store.forget_connection(prod).unwrap());
    assert!(!store.forget_connection(prod).unwrap());
    assert_eq!(store.connections().unwrap().len(), 1);
}

#[test]
fn a_bastion_is_saved_with_its_key_and_can_be_taken_away() {
    let store = Store::open_in_memory().unwrap();
    let agent = Route::new("bastion.example.com", "deploy");
    let filed = Route::new("bastion.example.com", "deploy")
        .with_port(2222)
        .with_key(SshKey::File("/Users/me/.ssh/id_ed25519".into()));
    let id = store
        .save_connection(
            None,
            &ConnectionSettings {
                route: Some(&agent),
                ..settings("behind")
            },
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].route.as_ref(), Some(&agent));

    store
        .save_connection(
            Some(id),
            &ConnectionSettings {
                route: Some(&filed),
                ..settings("behind")
            },
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].route.as_ref(), Some(&filed));

    store
        .save_connection(Some(id), &settings("behind"))
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].route, None);
}

#[test]
fn an_opened_connection_remembers_the_servers_version() {
    let store = Store::open_in_memory().unwrap();
    let id = store.save_connection(None, &settings("v")).unwrap();
    assert_eq!(store.connections().unwrap()[0].server_version, None);
    store.connection_opened(id, "16.4").unwrap();
    let saved = &store.connections().unwrap()[0];
    assert_eq!(saved.server_version.as_deref(), Some("16.4"));
    assert!(saved.last_used_at.is_some());
}

#[test]
fn settings_are_kept_and_replaced() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.setting("welcomed").unwrap(), None);
    store.set_setting("welcomed", "1").unwrap();
    store.set_setting("welcomed", "2").unwrap();
    assert_eq!(store.setting("welcomed").unwrap().as_deref(), Some("2"));
}

#[test]
fn host_keys_are_trusted_per_server_once_each() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(
        store.trusted_host_keys("bastion", 22).unwrap(),
        [] as [Box<str>; 0]
    );
    store.trust_host_key("bastion", 22, "SHA256:aaa").unwrap();
    store.trust_host_key("bastion", 22, "SHA256:aaa").unwrap();
    store.trust_host_key("bastion", 2222, "SHA256:bbb").unwrap();
    assert_eq!(
        store.trusted_host_keys("bastion", 22).unwrap(),
        ["SHA256:aaa".into()]
    );
    assert_eq!(
        store.trusted_host_keys("bastion", 2222).unwrap(),
        ["SHA256:bbb".into()]
    );
}

#[test]
fn a_second_connection_with_the_same_name_is_refused_by_name() {
    let store = Store::open_in_memory().unwrap();
    let first = store.save_connection(None, &settings("orders")).unwrap();
    let error = store
        .save_connection(None, &settings("orders"))
        .unwrap_err();
    assert!(
        matches!(&error, Error::NameTaken(name) if &**name == "orders"),
        "{error}"
    );
    // Renaming another one onto it is refused the same way.
    let other = store.save_connection(None, &settings("billing")).unwrap();
    assert!(matches!(
        store.save_connection(Some(other), &settings("orders")),
        Err(Error::NameTaken(_))
    ));
    assert_ne!(first, other);
}

#[test]
fn a_saved_value_this_build_does_not_know_is_an_error_not_a_guess() {
    let file = TempFile::new("unknown-engine");
    {
        let store = Store::open(&file.0).unwrap();
        store.save_connection(None, &settings("orders")).unwrap();
    }
    // As a newer Sequelizer with another engine might leave it.
    rusqlite::Connection::open(&file.0)
        .unwrap()
        .execute("UPDATE saved_connection SET engine = 'oracle'", [])
        .unwrap();
    let store = Store::open(&file.0).unwrap();
    assert!(matches!(store.connections(), Err(Error::Unreadable(_))));
}

#[test]
fn pins_are_kept_per_database_in_the_order_they_were_made() {
    let store = Store::open_in_memory().unwrap();
    let here = Scope {
        connection: "prod-orders",
        database: "orders",
    };
    let there = Scope {
        connection: "prod-orders",
        database: "billing",
    };
    store
        .pin(here, "public", "orders", ObjectKind::Table)
        .unwrap();
    store
        .pin(here, "public", "order_summary", ObjectKind::View)
        .unwrap();
    // Again: no second pin, and it keeps its place.
    store
        .pin(here, "public", "orders", ObjectKind::Table)
        .unwrap();
    store
        .pin(there, "public", "invoices", ObjectKind::Table)
        .unwrap();

    let pins = store.pins(here).unwrap();
    let names: Vec<(&str, ObjectKind)> = pins.iter().map(|p| (&*p.name, p.kind)).collect();
    assert_eq!(
        names,
        [
            ("orders", ObjectKind::Table),
            ("order_summary", ObjectKind::View)
        ]
    );
    assert!(
        store
            .unpin(here, "public", "orders", ObjectKind::Table)
            .unwrap()
    );
    assert!(
        !store
            .unpin(here, "public", "orders", ObjectKind::Table)
            .unwrap()
    );
    assert_eq!(store.pins(here).unwrap().len(), 1);
    assert_eq!(store.pins(there).unwrap().len(), 1);
}

#[test]
fn recent_objects_are_kept_per_database_newest_first_and_only_the_last_few() {
    let mut store = Store::open_in_memory().unwrap();
    let here = Scope {
        connection: "prod",
        database: "shop",
    };
    let there = Scope {
        connection: "prod",
        database: "billing",
    };
    for i in 0..10 {
        store
            .object_opened(here, "public", &format!("t{i}"), ObjectKind::Table)
            .unwrap();
    }
    // Opening one again moves it to the front instead of repeating it.
    store
        .object_opened(here, "public", "t3", ObjectKind::Table)
        .unwrap();
    store
        .object_opened(there, "public", "invoices", ObjectKind::Table)
        .unwrap();
    let names: Vec<String> = store
        .recent_objects(here)
        .unwrap()
        .iter()
        .map(|p| p.name.to_string())
        .collect();
    assert_eq!(names, ["t3", "t9", "t8", "t7", "t6", "t5", "t4", "t2"]);
    assert_eq!(
        usize::try_from(sequelizer_store::RECENT_OBJECTS).unwrap(),
        names.len()
    );
    let other = store.recent_objects(there).unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(&*other[0].name, "invoices");
}

#[test]
fn saved_sql_is_kept_by_name_per_database_newest_first() {
    let store = Store::open_in_memory().unwrap();
    let stuck = store
        .save_sql(
            PROD,
            "stuck orders",
            "SELECT * FROM orders WHERE status = 'stuck'",
        )
        .unwrap();
    store
        .save_sql(PROD, "refunds", "SELECT * FROM refunds")
        .unwrap();
    store.save_sql(DEV, "refunds", "SELECT 1").unwrap();
    // Saved again under the same name: replaced, and now the newest.
    let again = store
        .save_sql(
            PROD,
            "stuck orders",
            "SELECT id FROM orders WHERE status = 'stuck'",
        )
        .unwrap();
    assert_eq!(again, stuck);

    let saved = store.saved_sql(PROD).unwrap();
    let names: Vec<&str> = saved.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["stuck orders", "refunds"]);
    assert_eq!(
        &*saved[0].sql,
        "SELECT id FROM orders WHERE status = 'stuck'"
    );
    assert!(saved[0].saved_at > 0);
    assert_eq!(store.saved_sql(DEV).unwrap().len(), 1);

    assert!(store.forget_sql(stuck).unwrap());
    assert!(!store.forget_sql(stuck).unwrap());
    let names: Vec<Box<str>> = store
        .saved_sql(PROD)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, [Box::from("refunds")]);
}
