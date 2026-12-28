//! A lake listed in PostgreSQL with its files in S3: see
//! `scripts/test-lake.sh` for the servers.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

use sequelizer_engine::edit::Statement;
use sequelizer_engine::result::Limits;
use sequelizer_engine::storage::{SignIn, StoreKeys, StoreOptions};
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
    store: StoreKeys,
}

impl Servers {
    fn new() -> Self {
        Self {
            port: port("SEQUELIZER_LAKE_PG_PORT", 5520),
            store: StoreKeys {
                store: Store::S3,
                way: SignIn::Key,
                id: "sqzlake".into(),
                region: Some("us-east-1".into()),
                endpoint: Some(
                    format!("http://127.0.0.1:{}", port("SEQUELIZER_LAKE_S3_PORT", 9100)).into(),
                ),
                more: StoreOptions::default(),
            },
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
            storage: Storage::Keys(self.keys("sqzlakesecret")),
        }
    }

    fn keys<'a>(&'a self, secret: &'a str) -> Keys<'a> {
        Keys {
            to: &self.store,
            id: &self.store.id,
            secret,
            session: None,
            region: self.store.region.as_deref(),
        }
    }

    /// A `DuckDB` file of its own in the bucket, made afresh.
    fn put_file(&self, name: &str) -> String {
        let folder = std::env::temp_dir().join(format!("sqz-far-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let here = folder.join("shop.duckdb");
        std::fs::remove_file(&here).ok();
        let duck = duckdb::Connection::open(&here).unwrap();
        duck.execute_batch(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, kind INTEGER);
             INSERT INTO orders SELECT i, i % 7 FROM range(5000) t(i);",
        )
        .unwrap();
        drop(duck);
        let far = format!("s3://lake/{name}/shop.duckdb");
        let duck = duckdb::Connection::open_in_memory().unwrap();
        duck.execute_batch(&format!(
            "CREATE SECRET (TYPE s3, KEY_ID 'sqzlake', SECRET 'sqzlakesecret', REGION 'us-east-1',
               ENDPOINT {}, USE_SSL false, URL_STYLE 'path');
             COPY (SELECT content FROM read_blob({})) TO {} (FORMAT blob);
             COPY (SELECT 1 AS a) TO 's3://lake/{name}/one.parquet';",
            literal(self.host()),
            literal(&here.to_string_lossy()),
            literal(&far),
        ))
        .unwrap();
        std::fs::remove_dir_all(&folder).ok();
        far
    }

    fn host(&self) -> &str {
        let endpoint = self.store.endpoint.as_deref().unwrap_or_default();
        endpoint.trim_start_matches("http://")
    }

    /// A lake of its own in a schema of the catalog, made afresh.
    fn make(&self, schema: &str) {
        let duck = duckdb::Connection::open_in_memory().unwrap();
        let host = self.host();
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

#[test]
fn a_lake_in_another_schema_is_found() {
    let servers = Servers::new();
    servers.make("t_elsewhere");
    let address = servers.address("t_not_here", Some("sqz"));
    let error = Lake::open(&address, Opening::default()).unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::NoLake);
    let found = error.lakes_found();
    assert!(
        found.iter().any(|schema| **schema == *"t_elsewhere"),
        "{error}"
    );
    assert!(
        error.to_string().contains("in the schema t_not_here"),
        "{error}"
    );
    // This server has no encryption, which is told from one not trusted.
    let Catalog::Postgres {
        host,
        port,
        user,
        password,
        database,
        ca_file,
        schema,
        ..
    } = address.catalog
    else {
        panic!("a PostgreSQL catalog");
    };
    let encrypted = Address {
        catalog: Catalog::Postgres {
            host,
            port,
            user,
            password,
            database,
            ssl_mode: "require",
            ca_file,
            schema,
        },
        storage: Storage::Plain,
    };
    let error = Lake::open(&encrypted, Opening::default()).unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::NoTls, "{error}");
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
        store: Servers::new().store,
    };
    let (kind, said) = problem(&nobody.address("t_why", Some("wrong-one")));
    assert_eq!(kind, ConnectProblem::Unreachable, "{said}");
    let (kind, said) = problem(&servers.address("t_nothing", Some("sqz")));
    assert_eq!(kind, ConnectProblem::NoLake, "{said}");
    assert!(said.contains("no lake in the schema t_nothing"), "{said}");
}

#[test]
fn a_duckdb_file_in_a_store_is_read_and_never_changed() {
    let servers = Servers::new();
    let far = servers.put_file("t_far");
    let with = Storage::Keys(servers.keys("sqzlakesecret"));
    let file = Lake::open_file_with(&far, false, with).unwrap();
    // Another at the same time, as another window's.
    let again = Lake::open_file_with(&far, false, with).unwrap();
    assert_eq!(count(&file, "FROM orders"), 5_000);
    assert_eq!(count(&again, "FROM orders WHERE kind = 1"), 715);
    file.run("DELETE FROM orders").err().unwrap();
    let table = file.table("main", "orders").unwrap().unwrap();
    assert!(!table.writes.insert && !table.writes.delete);
    assert!(table.columns.iter().all(|column| !column.updatable));
    assert!(file.arrival().unwrap().bytes > 0);
    assert_eq!(count(&file, "FROM 's3://lake/t_far/one.parquet'"), 1);

    let ai = AiLake::open_file(&far, with).unwrap();
    let reading = Reading {
        access: AiAccess::Read,
        scope: AiScope::default(),
        limits: Limits::default(),
        personal: (Personal::Redacted, Marked::default()),
    };
    let rows = ai.read("SELECT count(*) FROM orders", &reading).unwrap();
    assert_eq!(rows.rows[0][0].as_deref(), Some("5000"));
    // Files beside it aren't the AI's to read, keys or none.
    ai.read("FROM 's3://lake/t_far/one.parquet'", &reading)
        .unwrap_err();
}

#[test]
fn a_file_here_reads_files_in_a_store_with_its_key() {
    let servers = Servers::new();
    servers.put_file("t_here");
    let folder = std::env::temp_dir().join(format!("sqz-here-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("here.duckdb");
    std::fs::remove_file(&path).ok();
    let path = path.to_string_lossy();
    let with = Storage::Keys(servers.keys("sqzlakesecret"));
    // Open in a window without the key first: they share one DuckDB.
    let plain = Lake::open_file(&path, true).unwrap();
    plain
        .run("FROM 's3://lake/t_here/one.parquet'")
        .err()
        .unwrap();
    let file = Lake::open_file_with(&path, false, with).unwrap();
    assert_eq!(count(&file, "FROM 's3://lake/t_here/one.parquet'"), 1);
    drop((plain, file));
    std::fs::remove_dir_all(&folder).ok();
}

#[test]
fn keys_that_ran_out_are_put_right_while_it_is_open() {
    let servers = Servers::new();
    servers.make("t_renew");
    let address = servers.address("t_renew", Some("sqz"));
    let old = Address {
        storage: Storage::Keys(servers.keys("expired")),
        ..address
    };
    let lake = Lake::open(&old, Opening::default()).unwrap();
    assert_eq!(
        lake.reach_files().unwrap_err().connect_problem(),
        ConnectProblem::FilesRefused
    );
    lake.renew(&servers.keys("sqzlakesecret")).unwrap();
    lake.reach_files().unwrap();
    // The AI's session, locked, takes them too.
    let ai = AiLake::open(&old).unwrap();
    let reading = Reading {
        access: AiAccess::Read,
        scope: AiScope::default(),
        limits: Limits::default(),
        personal: (Personal::Redacted, Marked::default()),
    };
    let sql = "SELECT sum(kind) FROM orders";
    ai.read(sql, &reading).unwrap_err();
    ai.renew(&servers.keys("sqzlakesecret")).unwrap();
    ai.read(sql, &reading).unwrap();
}

/// When the line to the catalog goes, as a commit crosses it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    /// The server never gets it.
    Before,
    /// The server keeps it, and its answer is lost.
    After,
}

/// A way to the catalog's server that `cut` closes at the next commit, and
/// that then lets nothing through until it is opened again.
fn cut_line(to: u16, cut: std::sync::Arc<std::sync::Mutex<Option<Cut>>>) -> u16 {
    use std::io::{Read as _, Write as _};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::Arc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut server = TcpStream::connect(("127.0.0.1", to)).unwrap();
            let (mut back_from, mut back_to) =
                (server.try_clone().unwrap(), client.try_clone().unwrap());
            let cut = Arc::clone(&cut);
            std::thread::spawn(move || {
                let mut bytes = vec![0; 1 << 16];
                let mut wrote = false;
                while let Ok(n @ 1..) = client.read(&mut bytes) {
                    let sent = &bytes[..n];
                    let says = |what: &[u8]| sent.windows(what.len()).any(|w| w == what);
                    // One that only read commits as well.
                    wrote |= says(b"INSERT INTO");
                    if wrote
                        && says(b"COMMIT")
                        && let Some(cut) = cut.lock().unwrap().take()
                    {
                        if cut == Cut::After {
                            // Nothing more comes back; it gets there.
                            client.shutdown(Shutdown::Both).ok();
                            server.write_all(sent).unwrap();
                            std::thread::sleep(std::time::Duration::from_millis(300));
                        }
                        break;
                    }
                    if server.write_all(sent).is_err() {
                        break;
                    }
                }
                client.shutdown(Shutdown::Both).ok();
                server.shutdown(Shutdown::Both).ok();
            });
            std::thread::spawn(move || std::io::copy(&mut back_from, &mut back_to));
        }
    });
    port
}

/// `DuckDB` says "failed to commit" whether the catalog's server kept it or
/// not: both are said to be unknown, never that nothing was changed.
#[test]
fn a_commit_whose_answer_is_lost_is_not_called_failed() {
    for (cut, kept) in [(Cut::Before, 100), (Cut::After, 99)] {
        let servers = Servers::new();
        servers.make("t_cut");
        let next = std::sync::Arc::new(std::sync::Mutex::new(None));
        let far = Servers {
            port: cut_line(servers.port, std::sync::Arc::clone(&next)),
            ..Servers::new()
        };
        let lake = Lake::open(&far.address("t_cut", Some("sqz")), Opening::default()).unwrap();
        assert_eq!(count(&lake, "FROM orders WHERE id < 100"), 100);
        *next.lock().unwrap() = Some(cut);
        let edit = Statement {
            sql: "DELETE FROM orders WHERE id = 7".into(),
            note: None,
            seen: None,
        };
        let said = lake.apply_edits(&[edit]).unwrap_err();
        assert!(said.lost(), "{said:?}");
        assert_eq!(*next.lock().unwrap(), None, "it was cut");
        // It reaches the server again by itself, and what is there is told.
        assert_eq!(count(&lake, "FROM orders WHERE id < 100"), kept, "{cut:?}");
        // One refused for a reason of its own isn't lost.
        let wrong = lake.run("INSERT INTO orders VALUES ('x', 0)").map(drop);
        assert!(!wrong.unwrap_err().lost());
    }
}
