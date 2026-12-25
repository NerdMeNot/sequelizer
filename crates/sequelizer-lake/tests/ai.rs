//! What the AI's session on a lake can't do.
#![expect(
    clippy::unwrap_used,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{Folder, open, shop};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, Marked, MarkedColumn, Personal};
use sequelizer_lake::{Address, AiLake, Catalog, Reading, Storage};

fn locked(folder: &Folder) -> AiLake {
    let path = folder.catalog();
    AiLake::open(&Address {
        catalog: Catalog::DuckDb { path: &path },
        storage: Storage::Plain,
    })
    .unwrap()
}

fn reading() -> Reading {
    Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (Personal::Sent, Marked::default()),
    }
}

#[test]
fn it_reads_with_a_limit_and_says_there_was_more() {
    let folder = shop();
    let lake = locked(&folder);
    let few = Reading {
        limits: Limits::default().with_rows(3),
        ..reading()
    };
    let rows = lake
        .read(
            "WITH t AS (SELECT status, count(*) AS n FROM sales.orders o \
             JOIN sales.customers c ON c.id = o.customer_id GROUP BY 1) \
             SELECT * FROM t, range(2) ORDER BY n DESC;",
            &few,
        )
        .unwrap();
    assert_eq!((rows.rows.len(), rows.more), (3, true));
    assert_eq!(&*rows.columns[0], "status");
    let plan = lake
        .plan("SELECT * FROM sales.paid", &reading(), true)
        .unwrap();
    assert!(
        plan.iter().any(|line| line.contains("sales.orders")),
        "{plan:?}"
    );
    lake.read(
        "SELECT * FROM sales.orders AT (VERSION => 5) LIMIT 1",
        &reading(),
    )
    .unwrap();
}

#[test]
fn nothing_but_a_plain_select_runs() {
    let folder = shop();
    let lake = locked(&folder);
    let beside = folder.path().join("files/out.parquet");
    for sql in [
        "DELETE FROM sales.orders",
        "WITH x AS (DELETE FROM sales.orders RETURNING *) SELECT * FROM x",
        "SELECT 1; SELECT 2",
        "SELECT 1); DROP TABLE sales.orders; SELECT * FROM (SELECT 1",
        "CREATE TABLE sales.t (a INT)",
        "CREATE TEMP TABLE t (a INT)",
        &format!("COPY sales.orders TO '{}'", beside.display()),
        "CALL ducklake_expire_snapshots('shop', older_than => now())",
        "SET enable_external_access = true",
        "SET lock_configuration = false",
        "ATTACH 'other.db'",
        "INSTALL spatial",
        "FROM (SHOW TABLES)",
        "SUMMARIZE sales.orders",
        "SELECT * FROM duckdb_secrets()",
        "SELECT * FROM ducklake_snapshots('shop')",
        "SELECT * FROM query('SELECT 1')",
        "SELECT * FROM read_text('/etc/hosts')",
        "SELECT * FROM '/etc/hosts'",
        "SELECT * FROM glob('/*')",
        "SELECT getenv('HOME')",
        "SELECT current_setting('temp_directory')",
        "SELECT * FROM __ducklake_metadata_shop.ducklake_snapshot",
        "SELECT * FROM information_schema.tables",
        &format!(
            "SELECT * FROM read_parquet('{}/files/**/*.parquet')",
            folder.path().display()
        ),
        &format!(
            "SELECT * FROM '{}/files/sales/orders/*.parquet'",
            folder.path().display()
        ),
        "SELECT (SELECT count(*) FROM read_csv('/etc/hosts'))",
    ] {
        let error = lake.read(sql, &reading()).expect_err(sql);
        assert!(!error.to_string().is_empty(), "{sql}");
        lake.plan(sql, &reading(), true).expect_err(sql);
    }
    assert!(!beside.exists());
    drop(lake);
    let lake = open(&folder);
    let rows = lake.arrival().unwrap().listed;
    assert_eq!(rows[0].rows, Some(10_000));
}

#[test]
fn a_mistake_is_told_so_it_can_be_put_right() {
    let folder = shop();
    let lake = locked(&folder);
    let error = lake
        .read("SELECT nope FROM sales.orders", &reading())
        .unwrap_err();
    assert!(error.to_string().contains("nope"), "{error}");
    let error = lake.read("SELEC 1", &reading()).unwrap_err();
    assert!(error.to_string().contains("syntax"), "{error}");
}

#[test]
fn it_keeps_to_its_scope_through_views_and_subqueries() {
    let folder = shop();
    let lake = locked(&folder);
    let customers = Reading {
        scope: AiScope::parse("sales.customers").unwrap(),
        ..reading()
    };
    lake.read("SELECT id FROM sales.customers", &customers)
        .unwrap();
    for sql in [
        "SELECT id FROM sales.orders",
        "SELECT id FROM sales.paid",
        "SELECT id FROM sales.customers WHERE id IN (SELECT customer_id FROM sales.orders)",
        "SELECT count(*) FROM sales.orders",
        "SELECT max(id) FROM sales.orders",
    ] {
        let error = lake.read(sql, &customers).expect_err(sql);
        assert!(error.to_string().contains("sales.orders"), "{sql}: {error}");
    }
}

#[test]
fn personal_columns_are_never_used_however_they_are_asked_for() {
    let folder = shop();
    open(&folder)
        .run("COMMENT ON COLUMN sales.customers.name IS 'Who [pii]'")
        .unwrap();
    let lake = locked(&folder);
    let marked: Marked = [MarkedColumn {
        schema: "sales".into(),
        table: "customers".into(),
        column: "email".into(),
    }]
    .into_iter()
    .collect();
    for personal in [Personal::Never, Personal::Redacted] {
        let strict = Reading {
            personal: (personal, marked.clone()),
            ..reading()
        };
        lake.read("SELECT id FROM (SELECT * FROM sales.customers)", &strict)
            .unwrap();
        for sql in [
            "SELECT * FROM sales.customers",
            "SELECT c FROM sales.customers c",
            "SELECT to_json(c) FROM sales.customers c",
            "SELECT max(email) FROM sales.customers",
            "SELECT min(name) FROM sales.customers",
            "SELECT id FROM sales.customers WHERE email LIKE 'c1%'",
            "SELECT id FROM sales.customers WHERE email > 'zzzz'",
            "SELECT count(*) FROM sales.customers WHERE email = 'nobody'",
            "SELECT id FROM sales.customers ORDER BY email",
            "SELECT length(\"EMAIL\") FROM sales.customers",
            "SELECT o.id FROM sales.orders o JOIN sales.customers c ON c.email = o.status",
            "SELECT count(DISTINCT email) FROM sales.customers",
            "SELECT email FROM sales.customers AT (VERSION => 4)",
            "SELECT COLUMNS('e.*') FROM sales.customers",
            "SELECT 1 WHERE EXISTS (FROM sales.customers WHERE email = 'c1@example.com')",
        ] {
            let error = lake.read(sql, &strict).expect_err(sql);
            assert!(error.to_string().contains("personal"), "{sql}: {error}");
        }
    }
    assert_eq!(
        lake.read("FROM sales.customers", &reading())
            .unwrap()
            .columns
            .len(),
        3
    );
}

#[test]
fn at_suggest_only_nothing_runs_and_a_slow_query_is_stopped() {
    let folder = shop();
    let lake = locked(&folder);
    let suggest = Reading {
        access: AiAccess::SuggestOnly,
        ..reading()
    };
    lake.read("SELECT 1", &suggest).unwrap_err();
    let hurried = Reading {
        limits: Limits::default().with_statement_timeout(std::time::Duration::from_millis(300)),
        ..reading()
    };
    let error = lake
        .read(
            "SELECT count(*) FROM range(100000000000) t(i) WHERE hash(i) = 1",
            &hurried,
        )
        .unwrap_err();
    assert!(error.to_string().contains("stopped"), "{error}");
    lake.read("SELECT 1", &reading()).unwrap();
}
