//! A lake listed in PostgreSQL with its files in S3: see
//! `scripts/test-lake.sh` for the servers.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, ConnectProblem, Marked, Personal};
use sequelizer_lake::listed::PartKind;
use sequelizer_lake::{
    Address, AiLake, Catalog, Keys, Lake, Opening, Ran, Reading, Storage, Store, literal,
};

fn port(name: &str, usual: u16) -> u16 {
    std::env::var(name).map_or(usual, |port| port.parse().expect("a port"))
}

struct Servers {
    port: u16,
    endpoint: String,
}

impl Servers {
    fn new() -> Self {
        Self {
            port: port("SEQUELIZER_LAKE_PG_PORT", 5520),
            endpoint: format!("http://127.0.0.1:{}", port("SEQUELIZER_LAKE_S3_PORT", 9100)),
        }
    }

    fn address<'a>(&'a self, schema: &'a str, password: Option<&'a str>) -> Address<'a> {
        Address {
            catalog: Catalog::Postgres {
                host: "127.0.0.1",
                port: self.port,
                user: "postgres",
                password,
                database: "lake",
                ssl_mode: "disable",
                ca_file: None,
                schema: Some(schema),
            },
            storage: Storage::Keys(Keys {
                kind: Store::S3,
                id: "sqzlake",
                secret: "sqzlakesecret",
                session: None,
                region: Some("us-east-1"),
                endpoint: Some(&self.endpoint),
            }),
        }
    }

    /// A lake of its own in a schema of the catalog, made afresh.
    fn make(&self, schema: &str) {
        let duck = duckdb::Connection::open_in_memory().unwrap();
        let host = self.endpoint.trim_start_matches("http://");
        duck.execute_batch(&format!(
            "ATTACH 'host=127.0.0.1 port={0} user=postgres password=sqz dbname=lake' AS pg (TYPE postgres);
             DROP SCHEMA IF EXISTS pg.{schema} CASCADE;
             CREATE SCHEMA pg.{schema};
             DETACH pg;
             CREATE SECRET (TYPE s3, KEY_ID 'sqzlake', SECRET 'sqzlakesecret', REGION 'us-east-1',
               ENDPOINT {1}, USE_SSL false, URL_STYLE 'path');
             ATTACH 'ducklake:postgres:host=127.0.0.1 port={0} user=postgres password=sqz dbname=lake'
               AS made (DATA_PATH 's3://lake/{schema}/', METADATA_SCHEMA '{schema}');
             CREATE TABLE made.orders AS SELECT i AS id, i % 7 AS kind FROM range(100000) t(i);
             COMMENT ON TABLE made.orders IS 'Orders';",
            self.port,
            literal(host),
        ))
        .unwrap();
    }
}

fn count(lake: &Lake, sql: &str) -> u64 {
    match lake.run(sql).unwrap() {
        Ran::Rows(mut rows) => rows.count().unwrap(),
        Ran::Done { .. } => panic!("rows"),
    }
}

#[test]
fn a_lake_in_postgresql_and_s3_is_read_changed_and_looked_back_on() {
    let servers = Servers::new();
    servers.make("t_whole");
    let address = servers.address("t_whole", Some("sqz"));
    let lake = Lake::open(&address, Opening::default()).unwrap();
    assert_eq!(count(&lake, "FROM main.orders"), 100_000);
    let listing = lake.objects().unwrap();
    assert_eq!(listing.objects().len(), 1, "{listing:?}");
    let catalog = lake.catalog().unwrap();
    assert_eq!(catalog.tables()[0].comment.as_deref(), Some("Orders"));
    lake.run("DELETE FROM orders WHERE id < 100").unwrap();
    assert_eq!(count(&lake, "FROM orders"), 99_900);
    assert_eq!(lake.snapshots(None, None, 10).unwrap()[0].changes.len(), 1);
    let files = lake.files("main", "orders").unwrap();
    assert!(files.count >= 1 && files.bytes > 1_000, "{files:?}");
    assert_eq!(
        lake.upkeep().unwrap().data_path.as_ref(),
        "s3://lake/t_whole/"
    );
    // The catalog's own tables, sorted and cut: this ended the session
    // before `remote_pushdown` was turned off.
    let own = "SELECT * FROM __ducklake_metadata_lake.t_whole.ducklake_snapshot \
               ORDER BY 1 DESC LIMIT 1";
    assert_eq!(count(&lake, own), 1);
    assert_eq!(count(&lake, "FROM orders"), 99_900);
}

/// Sessions of this database that have waited on a lock at all.
const TROUBLE: &str = "SELECT count(*), 7, 3, 100 FROM pg_locks l
    JOIN pg_stat_activity a ON a.pid = l.pid
    WHERE NOT l.granted AND a.datname = current_database()";

#[test]
fn how_its_catalog_is_doing_is_read_from_the_server_it_is_on() {
    let servers = Servers::new();
    servers.make("t_now");
    let address = servers.address("t_now", Some("sqz"));
    let lake = Lake::open(&address, Opening::default()).unwrap();
    assert!(lake.is_on_server());
    let now = lake.catalog_now(TROUBLE).unwrap();
    let server = now.server.unwrap();
    assert!(server.version.starts_with("17."), "{}", server.version);
    let trouble = server.trouble.unwrap();
    assert_eq!((trouble.connections, trouble.allowed), (3, 100));
    assert!(now.bytes > 0 && now.bytes <= server.database_bytes);
    assert!(now.parts.iter().any(|p| p.kind == PartKind::Files));

    // A server that doesn't know what is asked says the rest.
    let older = lake.catalog_now("SELECT no_such_column").unwrap();
    assert_eq!(older.server.unwrap().trouble, None);
    lake.trouble("SELECT no_such_column").unwrap_err();

    // A table of the lake's that is locked is sized without waiting.
    let other = duckdb::Connection::open_in_memory().unwrap();
    other
        .execute_batch(&format!(
            "ATTACH 'host=127.0.0.1 port={} user=postgres password=sqz dbname=lake' AS pg (TYPE postgres);
             BEGIN;
             CALL postgres_execute('pg', 'LOCK TABLE t_now.ducklake_data_file');",
            servers.port
        ))
        .unwrap();
    assert!(lake.catalog_now(TROUBLE).unwrap().bytes > 0);
    other.execute_batch("ROLLBACK").unwrap();

    // Its connections cut, as by a restart: said, or already made again,
    // and soon answered as before.
    other
        .execute_batch(
            "CALL postgres_execute('pg', 'SELECT pg_terminate_backend(pid) FROM pg_stat_activity
               WHERE pid <> pg_backend_pid() AND query LIKE ''%t_now%''');",
        )
        .unwrap();
    let again = (0..5).any(|_| lake.catalog_now(TROUBLE).is_ok());
    assert!(again, "{:?}", lake.catalog_now(TROUBLE));
}

#[test]
fn the_ai_reads_it_and_reaches_nothing_beside_it() {
    let servers = Servers::new();
    servers.make("t_ai");
    let lake = AiLake::open(&servers.address("t_ai", Some("sqz"))).unwrap();
    let reading = Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (Personal::Sent, Marked::default()),
    };
    let rows = lake
        .read("SELECT kind, count(*) FROM orders GROUP BY 1", &reading)
        .unwrap();
    assert_eq!(rows.rows.len(), 7);
    for sql in [
        "SELECT * FROM postgres_query('__ducklake_metadata_lake', 'SELECT 1')",
        "SELECT * FROM __ducklake_metadata_lake.t_ai.ducklake_snapshot",
        "COPY orders TO 's3://lake/t_ai/beside.parquet'",
        "SELECT * FROM 's3://lake/t_ai/main/orders/*.parquet'",
        "DELETE FROM orders",
    ] {
        lake.read(sql, &reading).expect_err(sql);
    }
}

#[test]
fn why_it_would_not_open_is_told_apart_and_never_with_a_secret() {
    let servers = Servers::new();
    servers.make("t_why");
    let problem = |address: &Address<'_>| {
        let error = Lake::open(address, Opening::default()).unwrap_err();
        let said = format!("{error} {error:?}");
        assert!(
            !said.contains("sqzlakesecret") && !said.contains("wrong-one"),
            "{said}"
        );
        (error.connect_problem(), said)
    };
    let wrong = servers.address("t_why", Some("wrong-one"));
    assert_eq!(problem(&wrong).0, ConnectProblem::PasswordRefused);
    let none = servers.address("t_why", None);
    let (kind, said) = problem(&none);
    assert_eq!(kind, ConnectProblem::PasswordNeeded, "{said}");
    let nobody = Servers {
        port: 1,
        endpoint: String::new(),
    };
    let (kind, said) = problem(&nobody.address("t_why", Some("wrong-one")));
    assert_eq!(kind, ConnectProblem::Unreachable, "{said}");
    let (_, said) = problem(&servers.address("t_nothing", Some("sqz")));
    assert!(said.contains("DuckLake"), "{said}");
}
