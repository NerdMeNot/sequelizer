//! The local store, through its public API only.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sequelizer_context::{Catalog, Column, Name, Reference, Table, TableKind};
use sequelizer_engine::cloud::CloudLogin;
use sequelizer_engine::way::{Proxy, ProxyKind, Way};
use sequelizer_engine::{
    AiAccess, AiPrivacy, AiScope, Engine, HostKey, Hue, Jump, ObjectKind, Personal, Protection,
    Route, SAMPLE_ROWS, STARTING_ENVIRONMENTS, Sharing, SshKey, Surface, TlsMode,
};
use sequelizer_store::{
    Actor, Audit, ConnectionAi, ConnectionSettings, EnvironmentProblem, Error, Joining,
    PasswordFrom, Ran, Scope, Store, Write, database_key,
};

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
fn history_keeps_the_newest_and_only_so_much_of_it() {
    let store = Store::open_in_memory().unwrap();
    store.record(&ran(DEV, "SELECT 'elsewhere'")).unwrap();
    for n in 0..10_150 {
        store.record(&ran(PROD, &format!("SELECT {n}"))).unwrap();
    }
    let many = store.history_count(PROD).unwrap();
    assert!((10_000..10_100).contains(&many), "{many}");
    assert_eq!(store.history(PROD, Some("10149"), 5).unwrap().len(), 1);
    let kept = store.history(PROD, None, 20_000).unwrap();
    assert_ne!(&*kept.last().unwrap().sql, "SELECT 0", "the oldest goes");
    assert_eq!(store.history_count(DEV).unwrap(), 1);

    // A few very long ones push the rest out, and the last is always kept.
    let long = "x".repeat(40 << 20);
    store.record(&ran(PROD, &long)).unwrap();
    assert!(store.history_count(PROD).unwrap() > 1);
    store.record(&ran(PROD, &long)).unwrap();
    assert_eq!(store.history_count(PROD).unwrap(), 1);
}

#[test]
fn cleared_history_is_not_in_the_file_either() {
    let file = TempFile::new("cleared");
    let store = Store::open(&file.0).unwrap();
    store.record(&ran(DEV, "SELECT 'othersecret'")).unwrap();
    for n in 0..300 {
        let sql = format!("UPDATE t SET card = 'zebracrossing{n}' WHERE id = {n}");
        store.record(&ran(PROD, &sql)).unwrap();
    }
    let holds = |word: &str| {
        ["", "-wal"].iter().any(|end| {
            let mut path = file.0.clone().into_os_string();
            path.push(end);
            std::fs::read(path)
                .is_ok_and(|bytes| bytes.windows(word.len()).any(|w| w == word.as_bytes()))
        })
    };
    assert!(holds("zebracrossing"));
    store.clear_history(PROD).unwrap();
    assert_eq!(store.history_count(PROD).unwrap(), 0);
    assert_eq!(store.history(PROD, Some("zebracrossing"), 5).unwrap(), []);
    assert!(!holds("zebracrossing"));
    assert!(holds("othersecret"));
    assert_eq!(store.history(DEV, Some("othersecret"), 5).unwrap().len(), 1);
}

#[test]
fn a_forgotten_entry_is_gone_from_the_list_and_the_search() {
    let store = Store::open_in_memory().unwrap();
    let kept = store.record(&ran(PROD, "SELECT * FROM orders")).unwrap();
    let gone = store.record(&ran(PROD, "SELECT * FROM orders o")).unwrap();
    // Another database's entry of that id is not this one.
    assert!(!store.forget_history(DEV, gone).unwrap());
    assert!(store.forget_history(PROD, gone).unwrap());
    assert!(!store.forget_history(PROD, gone).unwrap());
    let left: Vec<i64> = store
        .history(PROD, None, 10)
        .unwrap()
        .iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(left, [kept]);
    let found: Vec<i64> = store
        .history(PROD, Some("orders"), 10)
        .unwrap()
        .iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(found, [kept]);
    assert_eq!(store.history_count(PROD).unwrap(), 1);
}

#[test]
fn search_text_with_quotes_and_operators_is_safe() {
    let store = Store::open_in_memory().unwrap();
    store.record(&ran(PROD, "SELECT 'a\"b' -- NEAR")).unwrap();
    assert!(store.history(PROD, Some("\" OR NEAR( *"), 10).is_ok());
}

/// There was an Admin section once: what was done there is still told.
#[test]
fn what_admin_did_is_still_read_from_the_log() {
    let file = TempFile::new("audit-admin");
    let store = Store::open(&file.0).unwrap();
    let raw = rusqlite::Connection::open(&file.0).unwrap();
    raw.execute(
        "INSERT INTO audit (at, connection, database, actor, surface, sql, outcome)
         VALUES (1, ?1, ?2, 'person', 'admin', 'SELECT pg_terminate_backend(7);', 'ok')",
        rusqlite::params![PROD.connection, PROD.database],
    )
    .unwrap();
    let log = store.audit_log(PROD, 10).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log.first().unwrap().surface, Surface::Work);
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

fn written(text: &str) -> Write<'_> {
    Write {
        text,
        shape: None,
        by_ai: false,
        what: "You edited",
        at: SystemTime::UNIX_EPOCH,
    }
}

#[test]
fn table_knowledge_is_per_table_and_can_be_emptied() {
    let mut store = Store::open_in_memory().unwrap();
    let payments = Name::new("billing", "payments");
    store
        .write_knowledge(PROD, Some(&payments), written("amount is in cents"))
        .unwrap();
    store
        .write_knowledge(
            PROD,
            Some(&payments),
            written("amount is in cents\nrefunds are negative rows"),
        )
        .unwrap();
    assert_eq!(
        store
            .knowledge_versions(PROD, Some(&payments))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(store.knowledge(DEV, Some(&payments)).unwrap(), None);
    // Emptied, the text is gone from what the assistant reads; its
    // versions stay to bring back.
    store
        .write_knowledge(PROD, Some(&payments), written(""))
        .unwrap();
    assert_eq!(store.all_knowledge(PROD).unwrap(), Vec::new());
    assert_eq!(
        store
            .knowledge_versions(PROD, Some(&payments))
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_databases_knowledge_reads_back_by_name_and_only_its_own() {
    let mut store = Store::open_in_memory().unwrap();
    let payments = Name::new("billing", "payments");
    let orders = Name::new("public", "orders");
    store
        .write_knowledge(PROD, Some(&payments), written("amount is in cents"))
        .unwrap();
    store
        .write_knowledge(DEV, Some(&orders), written("not this database"))
        .unwrap();
    store
        .write_knowledge(PROD, Some(&orders), written("status 9 means lost"))
        .unwrap();
    let all = store.all_knowledge(PROD).unwrap();
    assert_eq!(
        all.iter()
            .map(|w| (w.table.as_ref().map(|n| &*n.table), &*w.text))
            .collect::<Vec<_>>(),
        [
            (Some("payments"), "amount is in cents"),
            (Some("orders"), "status 9 means lost")
        ]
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
        Table::new(
            Name::new("public", "daily_orders"),
            vec![Column::new("day", "date")],
        )
        .with_kind(TableKind::View),
        Table::new(Name::new("public", "kept_orders"), vec![]).with_kind(TableKind::Kept),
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

/// The starting environments' ids.
const LOCAL: i64 = 1;
const PRODUCTION: i64 = 4;

fn settings(name: &str) -> ConnectionSettings<'_> {
    ConnectionSettings {
        name,
        engine: Engine::Postgres,
        host: "orders-db.internal",
        port: 5432,
        database: "orders",
        user: "app_readonly",
        tls: TlsMode::Verify,
        environment: PRODUCTION,
        ai_access: AiAccess::SuggestOnly,
        way: None,
        joining: Joining::New("orders"),
        replica: false,
        password: &PasswordFrom::System,
        lake: None,
        file: None,
        keys: None,
    }
}

#[test]
fn connections_are_saved_edited_listed_by_use_and_forgotten() {
    let mut store = Store::open_in_memory().unwrap();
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
                environment: LOCAL,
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
    assert_eq!(&*all[1].environment.name, "local");
    assert_eq!(all[1].environment.protection, Protection::Personal);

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
    assert_eq!((edited.port, edited.environment.id), (5433, PRODUCTION));

    assert!(store.forget_connection(prod).unwrap());
    assert!(!store.forget_connection(prod).unwrap());
    assert_eq!(store.connections().unwrap().len(), 1);
}

#[test]
fn an_id_is_never_given_twice_so_nothing_is_inherited() {
    let mut store = Store::open_in_memory().unwrap();
    let first = store.save_connection(None, &settings("orders")).unwrap();
    let database = store.connections().unwrap()[0].group.id;
    let key = database_key(database);
    let scope = Scope {
        connection: &key,
        database: "",
    };
    let event = sequelizer_store::Event {
        id: 0,
        from: "2026-10-04".into(),
        last: "2026-10-04".into(),
        words: "Prices went up".into(),
    };
    store.keep_event(scope, &event).unwrap();
    store.forget_connection(first).unwrap();

    let next = store.save_connection(None, &settings("billing")).unwrap();
    let saved = store.connections().unwrap();
    assert_ne!(next, first);
    assert_ne!(saved[0].group.id, database);
}

#[test]
fn what_is_kept_goes_with_a_connection_as_it_is_renamed() {
    let mut store = Store::open_in_memory().unwrap();
    let id = store.save_connection(None, &settings("old")).unwrap();
    let was = Scope {
        connection: "old",
        database: "orders",
    };
    let now = Scope {
        connection: "new",
        ..was
    };
    store.record(&ran(was, "select 1")).unwrap();
    store.save_sql(was, "monthly", "select 2").unwrap();
    store.save_catalog(was, "print", &catalog()).unwrap();
    store.save_connection(Some(id), &settings("new")).unwrap();
    assert_eq!(store.history_count(now).unwrap(), 1);
    assert_eq!(store.history_count(was).unwrap(), 0);
    assert_eq!(store.saved_sql(now).unwrap().len(), 1);
    assert!(store.cached_tables(now).unwrap().is_some());
}

#[test]
fn every_sections_entry_is_kept_in_the_audit_log() {
    let store = Store::open_in_memory().unwrap();
    let all = [
        Surface::Work,
        Surface::Converse,
        Surface::Questions,
        Surface::Dashboards,
        Surface::Monitor,
        Surface::Lake,
        Surface::Optimise,
    ];
    for surface in all {
        store
            .audit(&Audit {
                scope: PROD,
                actor: Actor::Person,
                surface,
                sql: "select 1",
                question: None,
                approved_by: None,
                outcome: "ok",
            })
            .unwrap();
    }
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), all.len());
}

#[test]
fn a_bastion_is_saved_with_its_key_and_can_be_taken_away() {
    let mut store = Store::open_in_memory().unwrap();
    let agent = Way::Bastion(Route::new("bastion.example.com", "deploy"));
    let filed = Route::new("bastion.example.com", "deploy")
        .with_port(2222)
        .with_key(SshKey::File("/Users/me/.ssh/id_ed25519".into()))
        .with_jump(Jump::from_key("ana@gate.example.com:22"));
    let filed = Way::Bastion(filed);
    let id = store
        .save_connection(
            None,
            &ConnectionSettings {
                way: Some(&agent),
                ..settings("behind")
            },
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].way.as_ref(), Some(&agent));

    store
        .save_connection(
            Some(id),
            &ConnectionSettings {
                way: Some(&filed),
                ..settings("behind")
            },
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].way.as_ref(), Some(&filed));

    store
        .save_connection(Some(id), &settings("behind"))
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].way, None);

    // Another way takes the bastion's place, whole.
    let proxy = Way::Proxy(Proxy {
        kind: ProxyKind::Http,
        host: "proxy.corp".into(),
        port: 3128,
        user: Some("ana".into()),
    });
    for way in [&filed, &proxy] {
        let with = ConnectionSettings {
            way: Some(way),
            ..settings("behind")
        };
        store.save_connection(Some(id), &with).unwrap();
        assert_eq!(store.connections().unwrap()[0].way.as_ref(), Some(way));
    }
}

#[test]
fn an_opened_connection_remembers_the_servers_version() {
    let mut store = Store::open_in_memory().unwrap();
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
    assert_eq!(store.trusted_host_keys("bastion", 22).unwrap(), []);
    let key = |port, fingerprint: &str| HostKey {
        host: "bastion".into(),
        port,
        fingerprint: fingerprint.into(),
    };
    let (usual, other) = (key(22, "SHA256:aaa"), key(2222, "SHA256:bbb"));
    for key in [&usual, &usual, &other] {
        store.trust_host_key(key).unwrap();
    }
    assert_eq!(store.trusted_host_keys("bastion", 22).unwrap(), [usual]);
    assert_eq!(store.trusted_host_keys("bastion", 2222).unwrap(), [other]);
}

#[test]
fn a_second_connection_with_the_same_name_is_refused_by_name() {
    let mut store = Store::open_in_memory().unwrap();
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
        let mut store = Store::open(&file.0).unwrap();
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

#[test]
fn structure_changes_are_kept_between_catalog_reads() {
    use std::time::SystemTime;
    let mut store = Store::open_in_memory().unwrap();
    let now = SystemTime::now();
    let catalog = |columns: &[(&str, &str)]| {
        Catalog::new(vec![Table::new(
            Name::new("billing", "refunds"),
            columns.iter().map(|(n, t)| Column::new(n, t)).collect(),
        )])
    };
    let first = catalog(&[("id", "int"), ("reason", "text")]);
    // Nothing cached: no count, rather than none.
    assert_eq!(store.cached_tables(PROD).unwrap(), None);
    // The first catalog seen is only cached.
    assert_eq!(store.note_catalog(PROD, "f1", &first, now).unwrap(), []);
    assert_eq!(store.cached_tables(PROD).unwrap(), Some(1));
    assert_eq!(store.cached_tables(DEV).unwrap(), None);
    // Its schemas, for picking what the AI may read.
    assert_eq!(store.cached_schemas(PROD).unwrap(), [Box::from("billing")]);
    assert_eq!(store.cached_schemas(DEV).unwrap(), Vec::<Box<str>>::new());
    assert!(store.load_catalog(PROD).unwrap().is_some());
    // The same fingerprint again: nothing to compare.
    assert_eq!(store.note_catalog(PROD, "f1", &first, now).unwrap(), []);
    assert_eq!(store.unseen_changes(PROD).unwrap(), None);
    let second = catalog(&[("id", "int"), ("reason_code", "text")]);
    let later = now + Duration::from_secs(3_600);
    let said = |shifts: &[sequelizer_context::Shift]| -> Vec<String> {
        shifts.iter().map(ToString::to_string).collect()
    };
    let lines = [
        "billing.refunds: reason_code added",
        "billing.refunds: reason dropped",
    ];
    let found = store.note_catalog(PROD, "f2", &second, later).unwrap();
    assert_eq!(said(&found), lines);
    let kept = store.structure_changes(PROD, 10).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(store.structure_changes(DEV, 10).unwrap(), []);
    // Unseen since the read before it, and only where it happened.
    let unseen = store.unseen_changes(PROD).unwrap().unwrap();
    assert_eq!(said(&unseen.shifts), lines);
    let whole = |at: SystemTime| at.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(unseen.since.map(whole), Some(whole(now)));
    assert_eq!(store.unseen_changes(DEV).unwrap(), None);
    // Seen: kept for the record, not told again.
    store.changes_seen(DEV).unwrap();
    assert!(store.unseen_changes(PROD).unwrap().is_some());
    store.changes_seen(PROD).unwrap();
    assert_eq!(store.unseen_changes(PROD).unwrap(), None);
    assert_eq!(store.structure_changes(PROD, 10).unwrap().len(), 2);
    // The cache is the new catalog now.
    let (fingerprint, cached) = store.load_catalog(PROD).unwrap().unwrap();
    assert_eq!(&*fingerprint, "f2");
    assert_eq!(cached, second);
}

fn passed(model: &str) -> sequelizer_store::Check {
    sequelizer_store::Check {
        at: UNIX_EPOCH + Duration::from_secs(1_765_000_000),
        model: model.into(),
        reply: "OK".into(),
        elapsed: Duration::from_millis(412),
        cost_usd: Some(0.000_002),
    }
}

#[test]
fn an_ai_provider_keeps_its_check_and_never_a_key() {
    use sequelizer_store::KeyFrom;
    let store = Store::open_in_memory().unwrap();
    store
        .keep_ai_provider(
            "anthropic",
            KeyFrom::Keychain,
            None,
            &passed("anthropic/claude-haiku-5-5"),
        )
        .unwrap();
    store
        .keep_ai_provider(
            "ollama",
            KeyFrom::None,
            Some("http://localhost:11434"),
            &passed("ollama/qwen3:8b"),
        )
        .unwrap();
    let providers = store.ai_providers().unwrap();
    assert_eq!(providers.len(), 2);
    let anthropic = providers
        .iter()
        .find(|p| &*p.vendor == "anthropic")
        .unwrap();
    assert_eq!(anthropic.key_from, KeyFrom::Keychain);
    assert_eq!(anthropic.address, None);
    assert_eq!(
        anthropic.checked,
        Some(passed("anthropic/claude-haiku-5-5"))
    );
    let ollama = providers.iter().find(|p| &*p.vendor == "ollama").unwrap();
    assert_eq!(ollama.address.as_deref(), Some("http://localhost:11434"));

    // Checked again: one row, the newer check.
    let again = sequelizer_store::Check {
        reply: "OK.".into(),
        ..passed("anthropic/claude-haiku-5-5")
    };
    store
        .keep_ai_provider("anthropic", KeyFrom::Environment, None, &again)
        .unwrap();
    let providers = store.ai_providers().unwrap();
    assert_eq!(providers.len(), 2);
    let anthropic = providers
        .iter()
        .find(|p| &*p.vendor == "anthropic")
        .unwrap();
    assert_eq!(anthropic.key_from, KeyFrom::Environment);
    assert_eq!(anthropic.checked.as_ref().map(|c| &*c.reply), Some("OK."));
}

#[test]
fn forgetting_a_provider_clears_the_jobs_that_used_it_only() {
    use sequelizer_store::KeyFrom;
    let mut store = Store::open_in_memory().unwrap();
    store
        .keep_ai_provider("open_ai", KeyFrom::Keychain, None, &passed("open_ai/x"))
        .unwrap();
    store.set_ai_job_model("answers", "open_ai/x").unwrap();
    // `_` is a LIKE wildcard: a vendor named "openxai" must not match.
    store.set_ai_job_model("review", "openxai/y").unwrap();
    store
        .set_ai_job_model("memory", "anthropic/claude-haiku-5-5")
        .unwrap();

    store.set_ai_first_model("answers", "open_ai/mini").unwrap();
    store.set_ai_first_model("review", "openxai/mini").unwrap();

    assert!(store.forget_ai_provider("open_ai").unwrap());
    assert_eq!(store.ai_first_model("answers").unwrap(), None);
    assert!(store.ai_first_model("review").unwrap().is_some());
    assert!(!store.forget_ai_provider("open_ai").unwrap());
    assert_eq!(store.ai_providers().unwrap().len(), 0);
    assert_eq!(store.ai_job_model("answers").unwrap(), None);
    assert_eq!(
        store.ai_job_model("review").unwrap().as_deref(),
        Some("openxai/y")
    );
    assert_eq!(
        store.ai_job_model("memory").unwrap().as_deref(),
        Some("anthropic/claude-haiku-5-5")
    );
}

#[test]
fn a_cheaper_model_goes_first_only_once_turned_on() {
    use sequelizer_store::Tier;
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.ai_tier("answers").unwrap(), None);
    for tier in [Tier::First, Tier::Stronger, Tier::Cheaper] {
        store.set_ai_tier("answers", Some(tier)).unwrap();
        assert_eq!(store.ai_tier("answers").unwrap(), Some(tier));
    }
    assert_eq!(store.ai_tier("review").unwrap(), None);
    store.set_ai_tier("answers", None).unwrap();
    assert_eq!(store.ai_tier("answers").unwrap(), None);
}

#[test]
fn spend_is_summed_per_job_from_a_time_on() {
    use sequelizer_store::AiUse;
    use std::time::{Duration, UNIX_EPOCH};
    let store = Store::open_in_memory().unwrap();
    let day = |d: u64| UNIX_EPOCH + Duration::from_secs(1_764_547_200 + d * 86_400);
    let used = |at, job, cost| AiUse {
        at,
        job,
        model: "anthropic/claude-sonnet-5-5",
        tokens_in: Some(6_000),
        tokens_cached: Some(4_000),
        tokens_out: Some(550),
        cost_usd: cost,
    };
    store.ai_used(&used(day(0), "answers", Some(0.5))).unwrap();
    store.ai_used(&used(day(3), "answers", Some(0.25))).unwrap();
    store.ai_used(&used(day(3), "answers", None)).unwrap();
    store.ai_used(&used(day(4), "review", Some(0.3))).unwrap();

    let spend = store.ai_spend_since(day(1)).unwrap();
    let answers = spend.job("answers").unwrap();
    assert_eq!(
        (answers.requests, answers.tokens_in, answers.tokens_out),
        (2, 12_000, 1_100)
    );
    assert!((answers.usd - 0.25).abs() < 1e-9);
    assert_eq!(spend.job("review").map(|r| r.requests), Some(1));
    assert_eq!(spend.job("memory"), None);
    assert!((spend.total_usd() - 0.55).abs() < 1e-9);
    assert_eq!(store.ai_spend_since(day(9)).unwrap().total_usd(), 0.0);
}

#[test]
fn a_limit_reads_back_and_a_bad_one_is_none() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.ai_limit_usd().unwrap(), None);
    store.set_ai_limit_usd(40.0).unwrap();
    assert_eq!(store.ai_limit_usd().unwrap(), Some(40.0));
    store.set_setting("ai.limit_usd", "-3").unwrap();
    assert_eq!(store.ai_limit_usd().unwrap(), None);
    store.set_ai_limit_usd(5.0).unwrap();
    store.clear_ai_limit_usd().unwrap();
    assert_eq!(store.ai_limit_usd().unwrap(), None);
}

fn change<'a>(sql: &'a str, login: &'a str) -> Audit<'a> {
    Audit {
        scope: PROD,
        actor: Actor::Person,
        surface: Surface::Work,
        sql,
        question: None,
        approved_by: Some(login),
        outcome: "ok",
    }
}

#[test]
fn a_connection_without_ai_settings_has_its_environments_defaults() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let ai = store.connection_ai(prod, Protection::Protected).unwrap();
    assert_eq!(ai, ConnectionAi::default_for(Protection::Protected));
    assert!(!ai.privacy.sends_data());
}

#[test]
fn what_the_ai_may_read_is_kept_with_its_change_audited() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let audit = Audit {
        scope: PROD,
        actor: Actor::Person,
        surface: Surface::Work,
        sql: "-- AI scope",
        question: None,
        approved_by: Some("srini"),
        outcome: "ok",
    };
    let billing = AiScope::parse("billing, public.orders").unwrap();
    store
        .set_ai_scope(prod, Protection::Protected, &billing, &audit)
        .unwrap();
    let ai = store.connection_ai(prod, Protection::Protected).unwrap();
    assert_eq!(ai.scope, billing);
    // Privacy starts at the environment's defaults, untouched by the scope.
    assert_eq!(ai.privacy, AiPrivacy::default_for(Protection::Protected));
    store
        .set_ai_scope(prod, Protection::Protected, &AiScope::everything(), &audit)
        .unwrap();
    assert!(
        store
            .connection_ai(prod, Protection::Protected)
            .unwrap()
            .scope
            .is_everything()
    );
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 2);
}

#[test]
fn what_other_ai_apps_are_shown_is_kept_apart_from_the_rest_and_audited() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let ai = |store: &Store| store.connection_ai(prod, Protection::Protected).unwrap();
    assert!(!store.ai_switches().unwrap().outside);
    assert_eq!(ai(&store).shared, Sharing::Nothing);

    let audit = change("-- Other AI apps", "srini");
    store.set_ai_outside(true, &audit).unwrap();
    store
        .set_ai_shared(prod, Protection::Protected, Sharing::Tables, &audit)
        .unwrap();
    assert!(store.ai_switches().unwrap().answers_outside());
    assert_eq!(ai(&store).shared, Sharing::Tables);
    // What the app's own assistant may do hasn't moved.
    let untouched = ConnectionAi {
        shared: Sharing::Tables,
        ..ConnectionAi::default_for(Protection::Protected)
    };
    assert_eq!(ai(&store), untouched);

    // Off and on again, each connection shares what it did.
    store.set_ai_outside(false, &audit).unwrap();
    assert!(!store.ai_switches().unwrap().answers_outside());
    assert_eq!(ai(&store).shared, Sharing::Tables);
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 3);
}

#[test]
fn what_other_ai_apps_wrote_is_told_from_the_rest_newest_first() {
    let store = Store::open_in_memory().unwrap();
    let asked = |sql, outcome| Audit {
        actor: Actor::Ai,
        approved_by: None,
        outcome,
        ..change(sql, "")
    };
    store.audit(&asked("SELECT 1", "ok")).unwrap();
    store
        .audit_outside(&asked("SELECT 2", "sent 1 row"), "Claude Code")
        .unwrap();
    store
        .audit_outside(&asked("SELECT 3", "not run"), "Cursor")
        .unwrap();
    let all = store.asked_outside(10).unwrap();
    let told: Vec<_> = all
        .iter()
        .map(|a| (&*a.app, &*a.sql, &*a.outcome))
        .collect();
    assert_eq!(
        told,
        [
            ("Cursor", "SELECT 3", "not run"),
            ("Claude Code", "SELECT 2", "sent 1 row")
        ]
    );
    assert_eq!(store.asked_outside(1).unwrap().len(), 1);
    // They are in the audit log with everything else.
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 3);
}

#[test]
fn who_starts_the_ais_queries_is_kept_with_its_change_audited() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let audit = change("-- AI", "srini");
    store
        .set_ai_running(prod, Protection::Protected, (AiAccess::Read, true), &audit)
        .unwrap();
    let ai = store.connection_ai(prod, Protection::Protected).unwrap();
    assert!(ai.unasked);
    // What it may be sent is as it was: nothing from a table.
    assert_eq!(ai.privacy, AiPrivacy::default_for(Protection::Protected));
    let saved = store.connections().unwrap();
    assert_eq!(saved[0].ai_access, AiAccess::Read);
    // Changing what it is sent leaves this alone.
    store
        .set_ai_privacy(prod, AiPrivacy::default_for(Protection::Shared), &audit)
        .unwrap();
    assert!(
        store
            .connection_ai(prod, Protection::Protected)
            .unwrap()
            .unasked
    );
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 2);
    // Lowered and raised again, its reads ask first.
    for access in [AiAccess::SuggestOnly, AiAccess::Read] {
        store.set_ai_access(prod, access, &audit).unwrap();
    }
    assert!(
        !store
            .connection_ai(prod, Protection::Protected)
            .unwrap()
            .unasked
    );
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 4);
    // A connection that isn't there keeps nothing, and logs nothing.
    assert!(
        store
            .set_ai_running(
                prod + 1,
                Protection::Protected,
                (AiAccess::Read, true),
                &audit
            )
            .is_err()
    );
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 4);
}

#[test]
fn a_connection_moved_into_production_drops_what_the_ai_may_do() {
    let mut store = Store::open_in_memory().unwrap();
    let id = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: LOCAL,
                ai_access: AiAccess::Read,
                ..settings("orders-local")
            },
        )
        .unwrap();
    store
        .set_ai_privacy(
            id,
            AiPrivacy {
                sample_rows: SAMPLE_ROWS,
                personal: Personal::Redacted,
                ..AiPrivacy::default_for(Protection::Personal)
            },
            &change("-- AI privacy: rows up to 50", "srini_rw"),
        )
        .unwrap();
    store
        .set_ai_running(
            id,
            Protection::Personal,
            (AiAccess::Read, true),
            &change("-- AI reads run", "srini_rw"),
        )
        .unwrap();
    assert_eq!(
        store.move_connection(id, PRODUCTION).unwrap(),
        AiAccess::SuggestOnly
    );
    let saved = &store.connections().unwrap()[0];
    assert_eq!(saved.environment.id, PRODUCTION);
    let strict = AiPrivacy::default_for(Protection::Protected);
    let ai = store.connection_ai(id, Protection::Protected).unwrap();
    assert_eq!(ai.privacy.personal, Personal::Never);
    assert!(!ai.unasked);
    assert!(ai.privacy.sample_rows <= strict.sample_rows);
    // Out of production it keeps suggest only until a person raises it.
    assert_eq!(
        store.move_connection(id, LOCAL).unwrap(),
        AiAccess::SuggestOnly
    );
    assert!(store.move_connection(id, 999).is_err());
    assert!(store.move_connection(999, LOCAL).is_err());
}

#[test]
fn access_and_privacy_changes_land_with_their_audit_entries() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();

    store
        .set_ai_access(
            prod,
            AiAccess::Read,
            &change("-- AI access: Suggest only → Read", "srini_rw"),
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].ai_access, AiAccess::Read);

    let sends_rows = AiPrivacy {
        sample_rows: SAMPLE_ROWS,
        personal: Personal::Redacted,
        ..AiPrivacy::default_for(Protection::Protected)
    };
    store
        .set_ai_privacy(
            prod,
            sends_rows,
            &change("-- AI privacy: rows up to 50", "srini_rw"),
        )
        .unwrap();
    assert_eq!(
        store
            .connection_ai(prod, Protection::Protected)
            .unwrap()
            .privacy,
        sends_rows
    );

    let log = store.audit_log(PROD, 10).unwrap();
    assert_eq!(log.len(), 2);
    assert!(
        log.iter()
            .all(|e| e.approved_by.as_deref() == Some("srini_rw"))
    );

    // A connection that isn't there changes nothing, and logs nothing.
    assert!(
        store
            .set_ai_access(404, AiAccess::Read, &change("-- nothing", "x"))
            .is_err()
    );
    assert_eq!(store.audit_log(PROD, 10).unwrap().len(), 2);
}

/// Only what can be asked again on its own is offered: a question that
/// opened a conversation, answered by a query the AI wrote and that ran,
/// each once.
#[test]
fn questions_answered_before_can_be_asked_again() {
    use sequelizer_store::{AboutFrom, ThreadAbout, ThreadQuery, ThreadTurn, Whose};

    let mut store = Store::open_in_memory().unwrap();
    let at = SystemTime::now();
    let turn = |question: &str, sql: &str| ThreadTurn {
        question: question.into(),
        steps: Vec::new(),
        answer: "Two.".into(),
        model: "ollama/qwen3:8b".into(),
        input_tokens: None,
        output_tokens: None,
        cost_usd: None,
        query: Some(ThreadQuery {
            sql: sql.into(),
            name: "Late".into(),
            whose: Whose::Written,
            read_at: Some(at),
            chart: None,
            rows: None,
        }),
        about: None,
        aside: false,
    };
    let keep = |store: &mut Store, turns: &[ThreadTurn]| {
        let thread = store.start_thread(PROD, "Late", at).unwrap();
        for turn in turns {
            store.add_thread_turn(thread, turn).unwrap();
        }
    };
    let written = turn("SELECT 9", "SELECT 9").query.unwrap();
    keep(
        &mut store,
        &[ThreadTurn {
            query: Some(ThreadQuery {
                whose: Whose::Typed,
                ..written.clone()
            }),
            ..turn("SELECT 9", "")
        }],
    );
    keep(
        &mut store,
        &[ThreadTurn {
            query: Some(ThreadQuery {
                read_at: None,
                ..written
            }),
            ..turn("Never run?", "")
        }],
    );
    keep(
        &mut store,
        &[ThreadTurn {
            about: Some(ThreadAbout {
                name: "Returns".into(),
                sql: "SELECT 8".into(),
                from: AboutFrom::Query,
            }),
            ..turn("Why did it jump?", "SELECT 8")
        }],
    );
    assert_eq!(store.asked_before(PROD, 5).unwrap(), []);

    keep(
        &mut store,
        &[
            turn("How many are late?", "SELECT 1"),
            turn("And in May?", "SELECT 2"),
        ],
    );
    keep(&mut store, &[turn("how many are late? ", "SELECT 3")]);
    keep(&mut store, &[turn("Who is late?", "SELECT 4")]);
    let late = ("how many are late? ".into(), "SELECT 3".into());
    let who = ("Who is late?".into(), "SELECT 4".into());
    assert_eq!(store.asked_before(PROD, 1).unwrap().len(), 1);
    assert_eq!(store.asked_before(PROD, 5).unwrap(), [who, late]);
    assert_eq!(store.asked_before(DEV, 5).unwrap(), []);
}

#[test]
fn a_thread_is_named_and_pinned() {
    let store = Store::open_in_memory().unwrap();
    let at = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
    let first = store
        .start_thread(PROD, "Why are orders slow?", at)
        .unwrap();
    // Named by the person; a blank name is no name.
    assert!(store.rename_thread(first, "  Slow orders ").unwrap());
    assert!(!store.rename_thread(first, "  ").unwrap());
    assert_eq!(&*store.threads(PROD, 10).unwrap()[0].title, "Slow orders");
    assert!(!store.rename_thread(i64::MAX, "Nobody's").unwrap());

    // Pinned, it stays over newer ones until it is let go.
    let newer = store.start_thread(PROD, "And customers?", at).unwrap();
    let order = |store: &Store| -> Vec<(i64, bool)> {
        let listed = store.threads(PROD, 10).unwrap();
        listed.iter().map(|t| (t.id, t.pinned)).collect()
    };
    assert_eq!(order(&store), [(newer, false), (first, false)]);
    assert!(store.pin_thread(first, true).unwrap());
    assert_eq!(order(&store), [(first, true), (newer, false)]);
    assert!(store.pin_thread(first, false).unwrap());
    assert_eq!(order(&store), [(newer, false), (first, false)]);
}

#[test]
fn a_thread_keeps_its_turns_and_steps_and_is_forgotten_whole() {
    use sequelizer_store::{
        AboutFrom, StepKind, ThreadAbout, ThreadQuery, ThreadRows, ThreadStep, ThreadTurn, Whose,
    };
    let mut store = Store::open_in_memory().unwrap();
    let at = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
    let about = |from| {
        Some(ThreadAbout {
            name: "Orders a day".into(),
            sql: "SELECT 1".into(),
            from,
        })
    };
    let first = store
        .start_thread(PROD, "Why are orders slow?", at)
        .unwrap();
    let other = store.start_thread(DEV, "Not this database", at).unwrap();
    let cells = [Box::from([Some("late".into()), None])];
    let rows = ThreadRows::pack(&["status".into(), "orders".into()], &cells, &[]).unwrap();
    let turn = ThreadTurn {
        question: "Why are orders slow?".into(),
        steps: vec![
            ThreadStep {
                kind: StepKind::Look,
                name: "describe_table".into(),
                text: "public.orders".into(),
                said: String::new().into(),
                ok: true,
            },
            ThreadStep {
                kind: StepKind::Read,
                name: "run_query".into(),
                text: "SELECT count(*)\nFROM public.orders".into(),
                said: "1 row · 4 ms".into(),
                ok: true,
            },
        ],
        answer: "No index on placed_at.".into(),
        model: "ollama/qwen3:8b".into(),
        input_tokens: Some(1_800),
        output_tokens: None,
        cost_usd: None,
        query: Some(ThreadQuery {
            sql: "SELECT count(*) FROM orders WHERE status = 'late'".into(),
            name: "Late orders".into(),
            whose: Whose::Changed,
            read_at: Some(at),
            chart: Some("stacked".into()),
            rows: Some(rows),
        }),
        about: about(AboutFrom::Tile {
            board: 3,
            tile: 2,
            on: "Returns".into(),
            since: Some("since 22 Oct 2026".into()),
        }),
        aside: false,
    };
    let kept = store.add_thread_turn(first, &turn).unwrap();
    let again = ThreadTurn {
        question: "And the fix?".into(),
        steps: Vec::new(),
        cost_usd: Some(0.01),
        query: None,
        about: about(AboutFrom::Question(7)),
        ..turn.clone()
    };
    store.add_thread_turn(first, &again).unwrap();

    let listed = store.threads(PROD, 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (&*listed[0].title, listed[0].turns),
        ("Why are orders slow?", 2)
    );
    assert_eq!(
        store.thread(first).unwrap(),
        vec![turn.clone(), again.clone()]
    );

    // Read later, or its rows too many to keep: those from before go.
    let without = ThreadTurn {
        query: turn.query.clone().map(|query| ThreadQuery {
            rows: None,
            ..query
        }),
        ..turn.clone()
    };
    assert!(store.replace_thread_turn(kept, &without).unwrap());
    assert_eq!(store.thread(first).unwrap()[0], without);

    // Asked again: the kept turn becomes the version last seen, its steps
    // with it, in its place.
    let retried = ThreadTurn {
        answer: "An index on placed_at would help.".into(),
        steps: Vec::new(),
        about: about(AboutFrom::Query),
        ..turn.clone()
    };
    assert!(store.replace_thread_turn(kept, &retried).unwrap());
    assert_eq!(store.thread(first).unwrap(), vec![retried, again]);
    assert!(!store.replace_thread_turn(i64::MAX, &turn).unwrap());

    assert!(store.forget_thread(first).unwrap());
    assert_eq!(store.thread(first).unwrap().len(), 0);
    assert_eq!(store.threads(PROD, 10).unwrap().len(), 0);
    assert_eq!(store.threads(DEV, 10).unwrap()[0].id, other);
}

#[test]
fn the_local_offset_is_whole_minutes_within_a_day() {
    let store = Store::open_in_memory().unwrap();
    let offset = store.local_offset().unwrap();
    assert!(offset.abs() <= 14 * 3600, "{offset}");
    assert_eq!(offset % 60, 0, "{offset}");
}

#[test]
fn health_readings_are_kept_read_back_and_forgotten() {
    use sequelizer_engine::health::{Counter, Reading};

    let mut store = Store::open_in_memory().unwrap();
    let reading = |taken: i64| Reading {
        taken,
        reset: Some(10),
        all: Counter {
            calls: 120,
            total_ms: 4_500.5,
            count: 3,
        },
        hidden: Counter {
            calls: 20,
            total_ms: 0.5,
            count: 1,
        },
        statements: vec![(-42, 100, 4_000.0), (7, 0, 0.0)],
    };
    store
        .keep_health_reading("db:5432/orders", &reading(1_000), &[])
        .unwrap();
    store
        .keep_health_reading("db:5432/orders", &reading(5_000), &[])
        .unwrap();
    store
        .keep_health_reading("db:5432/other", &reading(2_000), &[])
        .unwrap();
    assert_eq!(
        store.health_readings("db:5432/orders").unwrap(),
        [1_000, 5_000]
    );
    let back = store
        .health_reading("db:5432/orders", 1_000)
        .unwrap()
        .unwrap();
    let mut statements = back.statements.clone();
    statements.sort_by_key(|s| s.0);
    assert_eq!(Reading { statements, ..back }, reading(1_000));
    // Keeping one forgets the stale, statements and all.
    store
        .keep_health_reading("db:5432/orders", &reading(9_000), &[1_000])
        .unwrap();
    assert_eq!(
        store.health_readings("db:5432/orders").unwrap(),
        [5_000, 9_000]
    );
    assert!(
        store
            .health_reading("db:5432/orders", 1_000)
            .unwrap()
            .is_none()
    );
    assert_eq!(store.health_readings("db:5432/other").unwrap(), [2_000]);
}

#[test]
fn a_new_store_starts_with_todays_four_environments_in_pipeline_order() {
    let store = Store::open_in_memory().unwrap();
    let found: Vec<_> = store
        .environments()
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.protection, e.hue))
        .collect();
    let starting: Vec<_> = STARTING_ENVIRONMENTS
        .into_iter()
        .map(|(name, protection, hue)| (name.into(), protection, hue))
        .collect();
    assert_eq!(found, starting);
    assert_eq!(found[0].0, "local".into());
    assert_eq!(store.environments().unwrap()[0].id, LOCAL);
    assert_eq!(store.environments().unwrap()[3].id, PRODUCTION);
}

#[test]
fn environments_are_named_by_the_person_and_go_before_production() {
    let mut store = Store::open_in_memory().unwrap();
    let uat = store
        .add_environment(" uat ", Protection::Shared, Hue::Purple)
        .unwrap()
        .unwrap();
    let names: Vec<_> = store
        .environments()
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(
        names,
        ["local", "development", "staging", "uat", "production"].map(Box::from)
    );
    assert_eq!(
        store
            .add_environment("UAT", Protection::Shared, Hue::Blue)
            .unwrap(),
        Err(EnvironmentProblem::NameTaken("UAT".into()))
    );
    assert_eq!(
        store
            .add_environment("  ", Protection::Shared, Hue::Blue)
            .unwrap(),
        Err(EnvironmentProblem::NoName)
    );
    // A colour means nothing by itself: a shared one may be red.
    let qa = store
        .add_environment("qa", Protection::Shared, Hue::Red)
        .unwrap()
        .unwrap();
    assert_eq!(store.environment(qa).unwrap().unwrap().hue, Hue::Red);

    store.move_environment(uat, 0).unwrap();
    assert_eq!(store.environments().unwrap()[0].id, uat);
    store.move_environment(uat, 99).unwrap();
    assert_eq!(store.environments().unwrap().last().unwrap().id, uat);

    assert_eq!(
        store
            .change_environment(qa, "staging", Protection::Shared, Hue::Blue)
            .unwrap(),
        Err(EnvironmentProblem::NameTaken("staging".into()))
    );
    store
        .change_environment(qa, "preprod", Protection::Shared, Hue::Blue)
        .unwrap()
        .unwrap();
    assert_eq!(&*store.environment(qa).unwrap().unwrap().name, "preprod");
}

#[test]
fn an_environment_in_use_or_the_last_one_is_not_removed() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    assert_eq!(
        store.remove_environment(PRODUCTION).unwrap(),
        Err(EnvironmentProblem::InUse {
            name: "production".into(),
            used: 1
        })
    );
    assert_eq!(store.environment_use().unwrap(), [(PRODUCTION, 1)]);
    for id in [LOCAL, 2, 3] {
        store.remove_environment(id).unwrap().unwrap();
    }
    store
        .forget_connection(store.connections().unwrap()[0].id)
        .unwrap();
    assert_eq!(
        store.remove_environment(PRODUCTION).unwrap(),
        Err(EnvironmentProblem::Last)
    );
    // Removing one that is gone changes nothing.
    store.remove_environment(LOCAL).unwrap().unwrap();
    assert!(
        store
            .add_environment("dr", Protection::Protected, Hue::Red)
            .unwrap()
            .is_ok()
    );
}

#[test]
fn becoming_protected_lowers_its_connections_and_leaving_it_raises_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    let staging = 3;
    let id = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: staging,
                ai_access: AiAccess::DraftWrites,
                ..settings("staging-orders")
            },
        )
        .unwrap();
    let open = AiPrivacy {
        query_text: true,
        sample_rows: SAMPLE_ROWS,
        personal: Personal::Sent,
    };
    store
        .set_ai_privacy(id, open, &change("-- AI privacy: everything", "srini_rw"))
        .unwrap();

    store
        .change_environment(staging, "staging", Protection::Protected, Hue::Amber)
        .unwrap()
        .unwrap();
    let saved = store.connections().unwrap().remove(0);
    assert_eq!(saved.ai_access, AiAccess::SuggestOnly);
    // Its colour stays the one picked: the kind decides nothing of it.
    assert_eq!(saved.environment.hue, Hue::Amber);
    let ai = store.connection_ai(id, Protection::Protected).unwrap();
    assert!(!ai.privacy.sends_data());
    assert_eq!(ai.privacy.personal, Personal::Never);

    store
        .change_environment(staging, "staging", Protection::Personal, Hue::Green)
        .unwrap()
        .unwrap();
    assert_eq!(
        store.connections().unwrap()[0].ai_access,
        AiAccess::SuggestOnly
    );
}

#[test]
fn environments_of_one_database_share_it_and_an_emptied_database_is_forgotten() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let orders = store.connections().unwrap()[0].group.id;
    let staging = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: 3,
                joining: Joining::Group(orders),
                ..settings("staging-orders")
            },
        )
        .unwrap();
    let replica = store
        .save_connection(
            None,
            &ConnectionSettings {
                joining: Joining::Group(orders),
                replica: true,
                ..settings("prod-orders-ro")
            },
        )
        .unwrap();
    let billing = store
        .save_connection(
            None,
            &ConnectionSettings {
                joining: Joining::New("billing"),
                database: "billing",
                ..settings("prod-billing")
            },
        )
        .unwrap();
    let names: Vec<_> = store
        .groups()
        .unwrap()
        .into_iter()
        .map(|g| g.name)
        .collect();
    assert_eq!(names, ["billing".into(), "orders".into()] as [Box<str>; 2]);
    let all = store.connections().unwrap();
    let in_orders: Vec<i64> = all
        .iter()
        .filter(|c| c.group.id == orders)
        .map(|c| c.id)
        .collect();
    assert_eq!(in_orders.len(), 3);
    assert!(in_orders.contains(&prod) && in_orders.contains(&staging));
    assert!(all.iter().find(|c| c.id == replica).unwrap().replica);

    // Joining orders leaves billing with nothing: it is forgotten.
    store
        .move_to_group(billing, Joining::Group(orders), false)
        .unwrap();
    assert_eq!(store.groups().unwrap().len(), 1);
    // Standing alone again makes a database of its own.
    let alone = store
        .move_to_group(billing, Joining::New("billing"), false)
        .unwrap();
    assert_ne!(alone, orders);
    assert!(store.rename_group(orders, "Orders ").unwrap());
    assert!(!store.rename_group(orders, "  ").unwrap());
    assert!(store.groups().unwrap().iter().any(|g| &*g.name == "Orders"));

    // Another's name is refused, however it is written.
    assert!(!store.rename_group(orders, "BILLING").unwrap());

    // One added to the wrong connection is moved, and not asked about.
    store.move_between(staging, Joining::Group(alone)).unwrap();
    let all = store.connections().unwrap();
    let moved = all.iter().find(|c| c.id == staging).unwrap();
    assert_eq!(moved.group.id, alone);
    assert!(moved.title().starts_with("billing · staging"));
    store.move_between(staging, Joining::Group(orders)).unwrap();

    for id in [prod, staging, replica] {
        store.forget_connection(id).unwrap();
    }
    assert_eq!(
        store
            .groups()
            .unwrap()
            .into_iter()
            .map(|g| g.id)
            .collect::<Vec<_>>(),
        [alone]
    );
    assert!(
        store
            .move_to_group(billing, Joining::Group(orders), false)
            .is_err()
    );
}

fn tables(names: &[&str]) -> Catalog {
    Catalog::new(
        names
            .iter()
            .map(|n| Table::new(Name::new("public", n), Vec::new()))
            .collect(),
    )
}

#[test]
fn a_lone_connection_is_asked_about_the_database_it_looks_like_until_kept_apart() {
    let mut store = Store::open_in_memory().unwrap();
    let prod = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let orders = store.connections().unwrap()[0].group.id;
    let shop = ["orders", "customers", "refunds", "items", "shipments"];
    store
        .save_catalog(
            Scope {
                connection: "prod-orders",
                database: "orders",
            },
            "v1",
            &tables(&shop),
        )
        .unwrap();
    let uat = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: 3,
                ..settings("uat-orders")
            },
        )
        .unwrap();
    // Four of its five tables are orders's: it looks like orders.
    let read = tables(&["orders", "customers", "refunds", "items", "flags_v2"]);
    let found = store.suggest_group(uat, &read).unwrap().unwrap();
    assert_eq!(found.group.id, orders);
    assert_eq!((found.likeness.shared, found.likeness.total), (4, 5));
    assert!(!found.as_replica);
    // Another production connection would join as a replica.
    let ro = store
        .save_connection(None, &settings("prod-orders-ro"))
        .unwrap();
    assert!(store.suggest_group(ro, &read).unwrap().unwrap().as_replica);
    // Too different: nothing.
    assert_eq!(
        store
            .suggest_group(uat, &tables(&["a", "b", "c", "orders"]))
            .unwrap(),
        None
    );
    // Kept apart: never asked again.
    store.keep_apart(uat, orders).unwrap();
    assert_eq!(store.suggest_group(uat, &read).unwrap(), None);
    // Once in a database with others, it isn't alone: nothing to ask.
    store
        .move_to_group(ro, Joining::Group(orders), true)
        .unwrap();
    assert_eq!(store.suggest_group(prod, &read).unwrap(), None);
}

#[test]
fn a_connection_added_to_a_database_it_hardly_looks_like_is_asked_about_once() {
    let mut store = Store::open_in_memory().unwrap();
    let staging = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: 3,
                ..settings("staging-orders")
            },
        )
        .unwrap();
    let orders = store.connections().unwrap()[0].group.id;
    let scope = |connection| Scope {
        connection,
        database: "orders",
    };
    let shop = [
        "orders",
        "customers",
        "refunds",
        "items",
        "shipments",
        "carts",
        "taxes",
    ];
    let eu = store.save_connection(None, &settings("shop-eu")).unwrap();
    store
        .move_to_group(eu, Joining::Group(orders), false)
        .unwrap();
    let other = tables(&["orders", "customers", "campaigns", "visits", "vouchers"]);
    // Nothing cached to hold it against: nothing is said.
    assert_eq!(store.misfit(eu, &other).unwrap(), None);
    store
        .save_catalog(scope("staging-orders"), "v1", &tables(&shop))
        .unwrap();
    let found = store.misfit(eu, &other).unwrap().unwrap();
    assert_eq!((found.like.id, found.shared), (staging, 2));
    assert_eq!((found.theirs.count, found.theirs.more()), (7, 1));
    let first: Vec<_> = found
        .ours
        .tables
        .iter()
        .map(|(t, both)| (&**t, *both))
        .collect();
    assert_eq!(
        first[..3],
        [("customers", true), ("orders", true), ("campaigns", false)]
    );
    // A part of the same database is still it, and an empty one may be.
    for fine in [&["orders", "customers", "refunds"][..], &["orders"], &[]] {
        assert_eq!(store.misfit(eu, &tables(fine)).unwrap(), None, "{fine:?}");
    }

    store.insist(eu, orders).unwrap();
    assert_eq!(
        store.misfit(eu, &other).unwrap(),
        None,
        "said to be the same"
    );

    let apart = store.separate(eu).unwrap();
    assert_ne!(apart.group.id, orders);
    assert_eq!(
        &*apart.group.name, "orders",
        "as it is called on its server"
    );
    assert_eq!(store.misfit(eu, &other).unwrap(), None);
    // Kept apart by a person: never suggested again.
    assert_eq!(store.suggest_group(eu, &tables(&shop)).unwrap(), None);
}

#[test]
fn a_lone_databases_knowledge_goes_with_it_when_it_joins_another() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let orders = store.connections().unwrap()[0].group.id;
    let uat = store
        .save_connection(
            None,
            &ConnectionSettings {
                environment: 3,
                ..settings("uat-orders")
            },
        )
        .unwrap();
    let alone = store
        .connections()
        .unwrap()
        .into_iter()
        .find(|c| c.id == uat)
        .unwrap()
        .group
        .id;
    let name = Name::new("public", "orders");
    let key = database_key(alone);
    let scope = Scope {
        connection: &key,
        database: "",
    };
    store
        .write_knowledge(scope, Some(&name), written("amounts are in cents"))
        .unwrap();
    let question = sequelizer_store::NewQuestion {
        name: "Orders a day".into(),
        ..Default::default()
    };
    store.save_question(scope, &question).unwrap();
    let board = sequelizer_engine::dashboard::Board::named("Orders");
    store.add_dashboard(scope, &board).unwrap();
    let event = sequelizer_store::Event {
        id: 0,
        from: "2026-10-04".into(),
        last: "2026-10-04".into(),
        words: "Prices went up".into(),
    };
    store.keep_event(scope, &event).unwrap();

    store
        .move_to_group(uat, Joining::Group(orders), false)
        .unwrap();
    let joined = database_key(orders);
    let now = Scope {
        connection: &joined,
        database: "",
    };
    assert_eq!(
        store.knowledge(now, Some(&name)).unwrap().unwrap().text,
        "amounts are in cents".into()
    );
    assert_eq!(store.knowledge(scope, Some(&name)).unwrap(), None);
    assert_eq!(store.questions(now).unwrap().len(), 1);
    assert_eq!(store.dashboards(now).unwrap().len(), 1);
    assert_eq!(store.events(now).unwrap().len(), 1);
}

#[test]
fn each_connection_keeps_where_its_password_comes_from() {
    let mut store = Store::open_in_memory().unwrap();
    let id = store
        .save_connection(
            None,
            &ConnectionSettings {
                password: &PasswordFrom::Ask,
                ..settings("prod-orders")
            },
        )
        .unwrap();
    assert_eq!(store.connections().unwrap()[0].password, PasswordFrom::Ask);
    store
        .save_connection(
            Some(id),
            &ConnectionSettings {
                password: &PasswordFrom::System,
                ..settings("prod-orders")
            },
        )
        .unwrap();
    assert_eq!(
        store.connections().unwrap()[0].password,
        PasswordFrom::System
    );
    let aws = CloudLogin::Aws {
        profile: "work: eu".into(),
        region: Some("eu-west-1".into()),
    };
    for from in [
        PasswordFrom::System,
        PasswordFrom::Ask,
        PasswordFrom::Cloud(aws),
        PasswordFrom::Cloud(CloudLogin::Google),
    ] {
        assert_eq!(PasswordFrom::from_key(&from.key()), Some(from));
    }
    assert_eq!(PasswordFrom::from_key("keychain-ish"), None);
}

#[test]
fn a_password_once_read_from_outside_is_asked_for_instead() {
    // Saved before Sequelizer stopped reading .pgpass and running commands.
    for old in ["libpq", "command:op read op://Team/orders/password"] {
        assert_eq!(PasswordFrom::from_key(old), Some(PasswordFrom::Ask));
    }
}

#[test]
fn a_connections_tls_files_are_kept_and_go_with_it() {
    use sequelizer_store::{KeptFile, TlsFiles};
    let mut store = Store::open_in_memory().unwrap();
    let id = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    assert_eq!(store.tls_files(id).unwrap(), TlsFiles::default());
    let files = TlsFiles {
        ca: Some(KeptFile {
            name: "ca-prod.pem".into(),
            pem: b"-----BEGIN CERTIFICATE-----".as_slice().into(),
        }),
        client_cert: None,
    };
    store.set_tls_files(id, &files).unwrap();
    assert_eq!(store.tls_files(id).unwrap(), files);
    assert_eq!(store.kept_certificates().unwrap(), (1, 0));
    store.set_tls_files(id, &TlsFiles::default()).unwrap();
    assert_eq!(store.tls_files(id).unwrap(), TlsFiles::default());
    assert_eq!(store.kept_certificates().unwrap(), (0, 0));
    store.set_tls_files(id, &files).unwrap();
    store.forget_connection(id).unwrap();
    assert_eq!(store.tls_files(id).unwrap(), TlsFiles::default());
}

#[test]
fn a_key_copied_in_is_told_from_a_key_file_and_a_password() {
    let mut store = Store::open_in_memory().unwrap();
    let keys = [
        ("kept", SshKey::Kept("id_ed25519".into())),
        ("file", SshKey::File("/Users/me/.ssh/id".into())),
        ("typed", SshKey::Password),
    ];
    for (name, key) in keys {
        let way = Way::Bastion(Route::new("bastion", "sam").with_key(key));
        store
            .save_connection(
                None,
                &ConnectionSettings {
                    way: Some(&way),
                    ..settings(name)
                },
            )
            .unwrap();
    }
    let keys: Vec<SshKey> = store
        .connections()
        .unwrap()
        .into_iter()
        .filter_map(|saved| saved.way?.bastion().map(|route| route.key.clone()))
        .collect();
    assert!(keys.contains(&SshKey::Kept("id_ed25519".into())));
    assert!(keys.contains(&SshKey::File("/Users/me/.ssh/id".into())));
    assert!(keys.contains(&SshKey::Password));
}

#[test]
fn tables_on_another_environment_are_found_by_name_from_its_cached_catalog() {
    use std::time::SystemTime;
    let mut store = Store::open_in_memory().unwrap();
    let tables = ["invoices", "invoice_lines", "orders", "late_invoices"];
    let catalog = Catalog::new(
        tables
            .iter()
            .map(|t| Table::new(Name::new("billing", t), vec![Column::new("id", "int")]))
            .collect(),
    );
    store
        .note_catalog(PROD, "f1", &catalog, SystemTime::now())
        .unwrap();
    let names = |needle: &str, limit: u32| -> Vec<String> {
        store
            .cached_tables_named(PROD, needle, limit)
            .unwrap()
            .into_iter()
            .map(|(schema, table)| format!("{schema}.{table}"))
            .collect()
    };
    // Case ignored, anywhere in the name, the shortest first.
    assert_eq!(
        names("INV", 10),
        [
            "billing.invoices",
            "billing.invoice_lines",
            "billing.late_invoices"
        ]
    );
    assert_eq!(names("inv", 1), ["billing.invoices"]);
    assert_eq!(names("refund", 10), Vec::<String>::new());
    // Nothing cached for the other: nothing found, and no error.
    assert_eq!(
        store.cached_tables_named(DEV, "inv", 10).unwrap(),
        Vec::new()
    );
}

#[test]
fn marks_and_checks_are_kept_per_database() {
    use sequelizer_context::Name;
    use sequelizer_context::atlas::{Check, Ledger, Mark, Source};

    let mut store = Store::open_in_memory().unwrap();
    let here = Scope {
        connection: "group-1",
        database: "orders",
    };
    let other = Scope {
        connection: "group-2",
        database: "orders",
    };
    let invoices = Name::new("billing", "invoices");
    let at = UNIX_EPOCH + Duration::from_secs(1_000);
    let drafted = Mark::new(Source::Drafted, at)
        .by("Claude Sonnet 5.5")
        .with_evidence(vec!["Values seen: 4 distinct".into(), "SELECT 1".into()]);
    store
        .mark_facts(
            here,
            &invoices,
            &[("code:status:4".into(), drafted.clone())],
        )
        .unwrap();
    store
        .mark_facts(
            here,
            &Ledger::database(),
            &[("term:Revenue".into(), Mark::new(Source::Told, at).by("sam"))],
        )
        .unwrap();
    let check = |environment: &str, ok| Check {
        environment: environment.into(),
        at,
        ok,
        note: "seen".into(),
    };
    store
        .check_facts(
            here,
            &invoices,
            &[("code:status:4".into(), check("staging", false))],
        )
        .unwrap();
    store
        .check_facts(
            here,
            &invoices,
            &[("code:status:4".into(), check("staging", true))],
        )
        .unwrap();
    let ledger = store.ledger(here).unwrap();
    assert_eq!(ledger.mark(&invoices, "code:status:4"), Some(&drafted));
    assert_eq!(
        ledger.checks(&invoices, "code:status:4"),
        &[check("staging", true)],
        "a check replaces the last on the same environment"
    );
    assert_eq!(
        ledger
            .mark(&Ledger::database(), "term:Revenue")
            .map(|m| m.source),
        Some(Source::Told)
    );
    assert_eq!(store.ledger(other).unwrap(), Ledger::default());

    store
        .forget_marks(here, &invoices, &["code:status:4".into()])
        .unwrap();
    let ledger = store.ledger(here).unwrap();
    assert!(ledger.mark(&invoices, "code:status:4").is_none());
    assert_eq!(ledger.checks(&invoices, "code:status:4"), []);
}

#[test]
fn a_window_opens_where_it_was_left() {
    use sequelizer_store::{KeptQuery, KeptTab, LeftOff};

    let mut store = Store::open_in_memory().unwrap();
    let id = store.save_connection(None, &settings("orders")).unwrap();
    let other = store.save_connection(None, &settings("other")).unwrap();
    assert_eq!(store.left_off(id).unwrap(), LeftOff::default());

    let left = LeftOff {
        tabs: vec![
            KeptTab::Page,
            KeptTab::Query(KeptQuery {
                sql: "SELECT 'é\n';".into(),
                cursor: 4,
                number: 3,
                title: None,
                reads: Some("orders, refunds".into()),
                saved: Some(7),
                file: Some("/a/é.sql".into()),
                mark: Some(i64::MIN),
                carried: Some("staging".into()),
            }),
            KeptTab::Object {
                schema: "public".into(),
                name: "Odd \"name\"".into(),
                kind: ObjectKind::MaterializedView,
            },
        ],
        active: 1,
    };
    store.keep_tabs(id, &left).unwrap();
    assert_eq!(store.left_off(id).unwrap(), left);
    assert_eq!(store.left_off(other).unwrap(), LeftOff::default());

    // Kept again: in place of the last, not beside it.
    let fewer = LeftOff {
        tabs: vec![KeptTab::Page],
        active: 0,
    };
    store.keep_tabs(id, &fewer).unwrap();
    assert_eq!(store.left_off(id).unwrap(), fewer);

    // Editing the connection keeps them; forgetting it forgets them.
    store
        .save_connection(Some(id), &settings("orders"))
        .unwrap();
    assert_eq!(store.left_off(id).unwrap(), fewer);
    store.forget_connection(id).unwrap();
    assert_eq!(store.left_off(id).unwrap(), LeftOff::default());
    assert!(store.keep_tabs(id, &fewer).is_err(), "no such connection");
}

/// What each environment's statistics say, and what a person said of a
/// line there, come back as kept, apart from each other.
#[test]
fn statistics_and_choices_are_kept_for_each_environment() {
    use sequelizer_context::facts::read_table;
    use sequelizer_context::fits::{Choice, ColumnStat, Stats};

    let mut store = Store::open_in_memory().unwrap();
    let scope = Scope {
        connection: "database:1",
        database: "",
    };
    let name = Name::new("sales", "refunds");
    let stat = ColumnStat {
        type_name: "numeric(10,2)".into(),
        read: true,
        distinct: Some(-0.5),
        nulls: Some(0.0),
        common: vec![("a\tb".into(), 0.25), ("9".into(), 0.125)],
        low: Some(1.5),
        middle: Some(34.0),
        high: Some(210.25),
        decimals: Some(true),
    };
    let stats: Stats = [
        ("amount".into(), stat),
        ("note".into(), ColumnStat::default()),
    ]
    .into();
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(9);
    for environment in [3, 4] {
        store
            .keep_column_stats(
                scope,
                environment,
                &[(name.clone(), stats.clone())].into(),
                at,
            )
            .unwrap();
    }
    store.keep_column_stats(scope, 4, &[].into(), at).unwrap();
    let (all, read) = store.column_stats(scope).unwrap();
    assert_eq!(all, [(3, [(name.clone(), stats)].into())].into());
    assert_eq!(read, [(3, at)].into());

    let cents = Box::new(read_table("columns:\n  amount:\n    unit: cents\n").unwrap());
    let said = [
        ("unit:amount", Choice::Here(cents)),
        ("per", Choice::Same),
        ("time:sent_at", Choice::Later),
        ("codes:status", Choice::Asked),
        ("leave-out:status <> 9", Choice::Here(Box::default())),
        ("personal:email", Choice::NotPersonal),
    ];
    for (line, choice) in &said {
        store.choose_fit(scope, 4, &name, line, choice).unwrap();
    }
    let kept = store.fit_choices(scope, 4).unwrap();
    assert_eq!(kept[&name].len(), said.len());
    for (line, choice) in &said {
        assert_eq!(kept[&name].get(*line), Some(choice));
    }
    assert!(store.fit_choices(scope, 3).unwrap().is_empty());
    store
        .forget_fits(scope, &name, &["unit:amount".to_owned()])
        .unwrap();
    assert_eq!(store.fit_choices(scope, 4).unwrap()[&name].len(), 5);
}

/// AI is on where both switches are: turning one connection or the whole
/// app off is recorded, changes nothing else, and comes back as it was.
#[test]
fn ai_is_turned_off_for_a_connection_or_for_the_app() {
    let mut store = Store::open_in_memory().unwrap();
    let one = store
        .save_connection(None, &settings("prod-orders"))
        .unwrap();
    let two = store
        .save_connection(None, &settings("prod-billing"))
        .unwrap();
    let switches = store.ai_switches().unwrap();
    assert!(switches.on(Some(one)) && switches.on(Some(two)) && switches.on(None));

    let kept = store.connection_ai(one, Protection::Protected).unwrap();
    let note = |sql| Audit {
        scope: PROD,
        actor: Actor::Person,
        surface: Surface::Work,
        sql,
        question: None,
        approved_by: Some("app_readonly"),
        outcome: "ok",
    };
    store
        .set_ai_on_connection(one, Protection::Protected, false, &note("-- off here"))
        .unwrap();
    let switches = store.ai_switches().unwrap();
    assert!(!switches.on(Some(one)) && switches.on(Some(two)) && switches.on(None));
    assert_eq!(
        store.connection_ai(one, Protection::Protected).unwrap(),
        kept,
        "only the switch moved"
    );

    store.set_ai_in_app(false, &note("-- off")).unwrap();
    let switches = store.ai_switches().unwrap();
    assert!(!switches.on(Some(two)) && !switches.on(None));
    // On again, the one turned off by itself stays off.
    store.set_ai_in_app(true, &note("-- on")).unwrap();
    let switches = store.ai_switches().unwrap();
    assert!(!switches.on(Some(one)) && switches.on(Some(two)));
    store
        .set_ai_on_connection(one, Protection::Protected, true, &note("-- on here"))
        .unwrap();
    assert!(store.ai_switches().unwrap().on(Some(one)));

    let told: Vec<_> = store
        .audit_log(PROD, 10)
        .unwrap()
        .into_iter()
        .map(|entry| entry.sql)
        .collect();
    assert_eq!(
        told.iter().map(|sql| &**sql).collect::<Vec<_>>(),
        ["-- on here", "-- on", "-- off", "-- off here"]
    );

    store
        .set_ai_on_connection(one, Protection::Protected, false, &note("-- off here"))
        .unwrap();
    store.forget_connection(one).unwrap();
    assert!(store.ai_switches().unwrap().off.is_empty());
}

/// New protected connections start with AI off once asked to; the ones
/// saved already, edits of them, and other environments are left alone.
#[test]
fn new_protected_connections_can_start_with_ai_off() {
    let mut store = Store::open_in_memory().unwrap();
    let before = store.save_connection(None, &settings("before")).unwrap();
    let note = Audit {
        scope: PROD,
        actor: Actor::Person,
        surface: Surface::Work,
        sql: "-- start off",
        question: None,
        approved_by: None,
        outcome: "ok",
    };
    store.set_ai_protected_start_off(true, &note).unwrap();
    let after = store.save_connection(None, &settings("after")).unwrap();
    let local = ConnectionSettings {
        environment: 1,
        ..settings("local")
    };
    let local = store.save_connection(None, &local).unwrap();
    store
        .save_connection(Some(before), &settings("before"))
        .unwrap();
    let switches = store.ai_switches().unwrap();
    assert!(switches.protected_start_off);
    assert_eq!(switches.off.into_iter().collect::<Vec<_>>(), [after]);
    assert!(store.ai_switches().unwrap().on(Some(local)));

    store.set_ai_protected_start_off(false, &note).unwrap();
    assert!(!store.ai_switches().unwrap().protected_start_off);
}

#[test]
fn a_lake_keeps_where_it_is_with_its_connection() {
    use sequelizer_engine::Engine;
    use sequelizer_engine::lake::{LakeCatalog, LakePlace};

    let mut store = Store::open_in_memory().unwrap();
    let on_server = LakePlace {
        catalog: LakeCatalog::Postgres {
            schema: Some("lake".into()),
        },
    };
    let in_a_file = LakePlace {
        catalog: LakeCatalog::Sqlite {
            path: "/data/shop.sqlite".into(),
        },
    };
    let settings = |lake| ConnectionSettings {
        engine: Engine::DuckLake,
        lake,
        ..settings("shop")
    };
    let id = store
        .save_connection(None, &settings(Some(&on_server)))
        .unwrap();
    let kept = |store: &Store| store.connections().unwrap().remove(0);
    assert_eq!(kept(&store).lake.as_ref(), Some(&on_server));
    assert_eq!(kept(&store).engine, Engine::DuckLake);
    store
        .save_connection(Some(id), &settings(Some(&in_a_file)))
        .unwrap();
    assert_eq!(kept(&store).lake.as_ref(), Some(&in_a_file));
    store.save_connection(Some(id), &settings(None)).unwrap();
    assert_eq!(kept(&store).lake, None);
}

#[test]
fn how_a_store_is_signed_in_to_is_kept_whole() {
    use sequelizer_engine::storage::{ObjectStore, SignIn, StoreKeys, StoreOptions};

    fn with(keys: Option<&StoreKeys>) -> ConnectionSettings<'_> {
        ConnectionSettings {
            keys,
            ..settings("shop")
        }
    }

    let mut store = Store::open_in_memory().unwrap();
    let keys = StoreKeys {
        store: ObjectStore::S3,
        way: SignIn::Profile,
        id: "work".into(),
        region: Some("eu-west-1".into()),
        endpoint: Some("minio.example.com".into()),
        more: StoreOptions {
            role: Some("arn:aws:iam::1:role/reader".into()),
            external_id: Some("x".into()),
            tenant: Some("t".into()),
            kms_key: Some("k".into()),
            project: Some("p".into()),
            bucket_in_host: true,
            requester_pays: true,
            unchecked: true,
        },
    };
    let id = store.save_connection(None, &with(Some(&keys))).unwrap();
    let kept = |store: &Store| store.connections().unwrap().remove(0).keys;
    assert_eq!(kept(&store).as_ref(), Some(&keys));
    let plain = StoreKeys {
        more: StoreOptions::default(),
        region: None,
        ..keys
    };
    store
        .save_connection(Some(id), &with(Some(&plain)))
        .unwrap();
    assert_eq!(kept(&store), Some(plain));
    store.save_connection(Some(id), &with(None)).unwrap();
    assert_eq!(kept(&store), None);
}

#[test]
fn a_database_in_a_file_keeps_its_path_beside_its_short_name() {
    use sequelizer_engine::Engine;

    let mut store = Store::open_in_memory().unwrap();
    let settings = |file| ConnectionSettings {
        engine: Engine::DuckDb,
        database: "shop",
        file,
        ..settings("shop")
    };
    let id = store
        .save_connection(None, &settings(Some("/data/shop.duckdb")))
        .unwrap();
    let kept = |store: &Store| store.connections().unwrap().remove(0);
    assert_eq!(kept(&store).file.as_deref(), Some("/data/shop.duckdb"));
    assert_eq!(&*kept(&store).database, "shop");
    assert_eq!(kept(&store).engine, Engine::DuckDb);
    store
        .save_connection(Some(id), &settings(Some("/new/shop.duckdb")))
        .unwrap();
    assert_eq!(kept(&store).file.as_deref(), Some("/new/shop.duckdb"));
}

#[test]
fn conversations_are_found_by_what_was_said() {
    use sequelizer_store::{ThreadQuery, ThreadTurn, Whose};

    let mut store = Store::open_in_memory().unwrap();
    let ours = Scope {
        connection: "c",
        database: "d",
    };
    let turn = |question: &str, answer: &str, sql: &str| ThreadTurn {
        question: question.into(),
        steps: Vec::new(),
        answer: answer.into(),
        model: "".into(),
        input_tokens: None,
        output_tokens: None,
        cost_usd: None,
        query: Some(ThreadQuery {
            sql: sql.into(),
            name: "Sales".into(),
            whose: Whose::Written,
            read_at: None,
            chart: None,
            rows: None,
        }),
        about: None,
        aside: true,
    };
    let at = SystemTime::UNIX_EPOCH;
    let first = store.start_thread(ours, "Sales in May", at).unwrap();
    let second = store.start_thread(ours, "Refunds", at).unwrap();
    let one = turn("How much?", "Up 100% on April.", "SELECT 1 FROM pay_ments");
    store.add_thread_turn(first, &one).unwrap();
    store
        .add_thread_turn(second, &turn("Which?", "None.", "SELECT 2"))
        .unwrap();
    assert_eq!(store.thread(first).unwrap(), [one]);
    let found = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(ToString::to_string).collect();
        store.threads_saying(ours, &words).unwrap()
    };
    assert_eq!(found(&["may", "april"]), [first], "its name and an answer");
    assert_eq!(found(&["select"]), [first, second]);
    // As typed: neither is a wildcard.
    assert_eq!(found(&["0%"]), [first]);
    assert_eq!(found(&["y_m"]), [first]);
    assert_eq!(found(&["n_ne"]), Vec::<i64>::new());
    assert_eq!(found(&["may", "refunds"]), Vec::<i64>::new());
}

/// What was set for one connection goes with it, and nobody else's does.
#[test]
fn a_connections_own_settings_are_forgotten_with_it() {
    use sequelizer_store::OwnSetting::{DescribeNew, SameDatabase, Token, Unwatched};
    let mut store = Store::open_in_memory().unwrap();
    let ids = ["orders", "billing"].map(|name| store.save_connection(None, &settings(name)));
    let [gone, stays] = ids.map(Result::unwrap);
    let each = [Token, Unwatched, DescribeNew, SameDatabase];
    for (own, id) in each.iter().flat_map(|own| [(own, gone), (own, stays)]) {
        store.set_setting(&own.key(id), "yes").unwrap();
    }
    store.forget_connection(gone).unwrap();
    for own in each {
        assert_eq!(store.setting(&own.key(gone)).unwrap(), None, "{own:?}");
        assert!(store.setting(&own.key(stays)).unwrap().is_some(), "{own:?}");
    }
}
