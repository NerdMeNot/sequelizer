//! Against a real PostgreSQL. Built only with `--features server-tests`;
//! the server is at `127.0.0.1:$SEQUELIZER_PG_PORT`, user and database `postgres`,
//! password `sqz`, with TLS on and a self-signed certificate.
//!
//! ```sh
//! SEQUELIZER_PG_PORT=5514 cargo test -p sequelizer-pg --features server-tests
//! ```

use std::time::Duration;

use sequelizer_context::Name;
use sequelizer_engine::{AiAccess, ConnectProblem, Version};
use sequelizer_pg::{
    AiServer, Cell, Error, Limits, LoginProblem, Outcome, Refused, Server, Tls, new_password,
};

/// Setup shared by the tests; a test that cannot reach its server fails.
#[cfg(test)]
mod setup {
    use sequelizer_pg::{ConnectOptions, Server, Tls};
    use tokio_postgres::NoTls;

    pub fn port() -> u16 {
        std::env::var("SEQUELIZER_PG_PORT")
            .expect(
                "server-tests need SEQUELIZER_PG_PORT: the port of a PostgreSQL 14+ on 127.0.0.1",
            )
            .parse()
            .expect("SEQUELIZER_PG_PORT is a port number")
    }

    pub fn options() -> ConnectOptions<'static> {
        options_for("postgres")
    }

    pub fn options_for(database: &str) -> ConnectOptions<'_> {
        ConnectOptions::new("127.0.0.1", "postgres", database)
            .with_port(port())
            .with_password("sqz")
            .with_tls(Tls::Off)
    }

    /// The usual login with no password given at all.
    pub fn without_password() -> ConnectOptions<'static> {
        ConnectOptions::new("127.0.0.1", "postgres", "postgres")
            .with_port(port())
            .with_tls(Tls::Off)
    }

    pub async fn server() -> Server {
        Server::connect(&options()).await.unwrap()
    }

    /// A plain connection for setting up and checking, outside the code under test.
    pub async fn admin() -> tokio_postgres::Client {
        admin_of("postgres").await
    }

    pub async fn admin_of(database: &str) -> tokio_postgres::Client {
        let url = format!(
            "host=127.0.0.1 port={} user=postgres password=sqz dbname={database}",
            port()
        );
        let (client, connection) = tokio_postgres::connect(&url, NoTls).await.unwrap();
        tokio::spawn(connection);
        client
    }
}

use setup::{admin, admin_of, options, options_for, server};

#[tokio::test]
async fn connects_and_knows_the_version() {
    let server = server().await;
    assert!(server.version() >= Version::new(14, 0));
    assert!(server.capabilities().has_schemas());
    assert!(server.is_open());
}

#[tokio::test]
async fn connects_over_tls_when_the_certificate_is_not_checked() {
    let server = Server::connect(&options().with_tls(Tls::Require))
        .await
        .unwrap();
    assert!(server.is_open());
}

#[tokio::test]
async fn refuses_a_certificate_the_keychain_does_not_trust() {
    let error = Server::connect(&options().with_tls(Tls::VerifyFull))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Postgres(_)), "{error}");
}

#[tokio::test]
async fn a_wrong_password_says_so() {
    let error = Server::connect(&options().with_password("nope"))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("password authentication failed"),
        "{error}"
    );
}

#[tokio::test]
async fn reads_tables_columns_keys_and_comments() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_cat CASCADE;
         CREATE SCHEMA sqz_cat;
         CREATE TABLE sqz_cat.customers (id bigint PRIMARY KEY, region text NOT NULL,
             UNIQUE (id, region));
         COMMENT ON TABLE sqz_cat.customers IS 'People who bought something';
         CREATE TABLE sqz_cat.orders (
             id bigint PRIMARY KEY,
             customer_id bigint REFERENCES sqz_cat.customers (id),
             region text,
             total numeric(12, 2),
             FOREIGN KEY (customer_id, region) REFERENCES sqz_cat.customers (id, region));
         COMMENT ON COLUMN sqz_cat.orders.total IS 'in cents';
         CREATE TABLE sqz_cat.events (at date NOT NULL) PARTITION BY RANGE (at);
         CREATE TABLE sqz_cat.events_2026 PARTITION OF sqz_cat.events
             FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
         INSERT INTO sqz_cat.customers SELECT g, 'eu' FROM generate_series(1, 500) g;
         ANALYZE sqz_cat.customers;",
    )
    .await
    .unwrap();

    let server = server().await;
    let catalog = server.catalog().await.unwrap();

    let orders = catalog.get(&Name::new("sqz_cat", "orders")).unwrap();
    let columns: Vec<(&str, &str)> = orders
        .columns
        .iter()
        .map(|c| (&*c.name, &*c.type_name))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", "bigint"),
            ("customer_id", "bigint"),
            ("region", "text"),
            ("total", "numeric(12,2)")
        ]
    );
    assert_eq!(
        orders.columns.get(3).unwrap().comment.as_deref(),
        Some("in cents")
    );
    let mut keys: Vec<(Vec<&str>, Vec<&str>)> = orders
        .references
        .iter()
        .map(|r| {
            assert_eq!(r.target, Name::new("sqz_cat", "customers"));
            (
                r.columns.iter().map(AsRef::as_ref).collect(),
                r.target_columns.iter().map(AsRef::as_ref).collect(),
            )
        })
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            (vec!["customer_id"], vec!["id"]),
            (vec!["customer_id", "region"], vec!["id", "region"])
        ]
    );

    let customers = catalog.get(&Name::new("sqz_cat", "customers")).unwrap();
    assert_eq!(
        customers.comment.as_deref(),
        Some("People who bought something")
    );
    assert_eq!(customers.row_estimate, Some(500));
    assert_eq!(
        orders.row_estimate, None,
        "never analysed: unknown, not zero"
    );

    assert!(catalog.get(&Name::new("sqz_cat", "events")).is_some());
    assert!(
        catalog.get(&Name::new("sqz_cat", "events_2026")).is_none(),
        "partitions are part of their table"
    );
    assert!(
        catalog
            .tables()
            .iter()
            .all(|t| !t.name.schema.starts_with("pg_"))
    );
}

#[tokio::test]
async fn the_fingerprint_changes_with_the_catalog_and_not_with_analyze() {
    // Its own database: the fingerprint covers every table, and the other
    // tests change tables in `postgres` while this one runs.
    // Two calls: neither statement may run inside a transaction block.
    let postgres = admin().await;
    postgres
        .batch_execute("DROP DATABASE IF EXISTS sqz_fp WITH (FORCE)")
        .await
        .unwrap();
    postgres
        .batch_execute("CREATE DATABASE sqz_fp")
        .await
        .unwrap();
    let db = admin_of("sqz_fp").await;
    db.batch_execute(
        "CREATE SCHEMA sqz_fp;
         CREATE TABLE sqz_fp.t (id int);
         INSERT INTO sqz_fp.t SELECT generate_series(1, 100);",
    )
    .await
    .unwrap();
    let server = Server::connect(&options_for("sqz_fp")).await.unwrap();
    let before = server.fingerprint().await.unwrap();
    assert_eq!(server.fingerprint().await.unwrap(), before);

    db.batch_execute("ANALYZE sqz_fp.t").await.unwrap();
    assert_eq!(server.fingerprint().await.unwrap(), before);

    db.batch_execute("COMMENT ON TABLE sqz_fp.t IS 'now described'")
        .await
        .unwrap();
    let commented = server.fingerprint().await.unwrap();
    assert_ne!(commented, before);

    db.batch_execute("ALTER TABLE sqz_fp.t ADD COLUMN note text")
        .await
        .unwrap();
    assert_ne!(server.fingerprint().await.unwrap(), commented);
}

#[tokio::test]
async fn the_ai_needs_read_access() {
    let mut server = server().await;
    let refused = server
        .ai_session(AiAccess::SuggestOnly, Limits::default())
        .unwrap_err();
    assert_eq!(refused, Refused::AccessTooLow);
    assert!(server.ai_session(AiAccess::Read, Limits::default()).is_ok());
}

#[tokio::test]
async fn the_ai_gets_at_most_the_row_limit() {
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default().with_rows(10))
        .unwrap();
    let rows = ai
        .read("SELECT g AS n, NULL::text AS nothing FROM generate_series(1, 50) g;")
        .await
        .unwrap();
    assert_eq!(&*rows.columns, [Box::from("n"), Box::from("nothing")]);
    assert_eq!(rows.rows.len(), 10);
    assert!(rows.more);
    assert_eq!(
        rows.rows.first().unwrap().first().unwrap().as_deref(),
        Some("1")
    );
    assert_eq!(rows.rows.first().unwrap().get(1).unwrap(), &None);

    let few = ai.read("SELECT 1 WHERE false").await.unwrap();
    assert_eq!(few.rows.len(), 0);
    assert!(!few.more);
    assert_eq!(few.columns.len(), 1);
}

#[tokio::test]
async fn the_ai_cannot_write_in_any_disguise() {
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS public.sqz_keep;
         DROP SEQUENCE IF EXISTS public.sqz_seq;
         CREATE SEQUENCE public.sqz_seq;
         CREATE TABLE public.sqz_keep (id int);
         INSERT INTO public.sqz_keep VALUES (1), (2);",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::DraftWrites, Limits::default())
        .unwrap();
    for sql in [
        "DELETE FROM public.sqz_keep",
        "SELECT 1; DELETE FROM public.sqz_keep",
        "WITH gone AS (DELETE FROM public.sqz_keep RETURNING *) SELECT * FROM gone",
        "DROP TABLE public.sqz_keep",
        "SELECT * FROM public.sqz_keep FOR UPDATE",
        "SELECT nextval('public.sqz_seq')",
        "CREATE TABLE public.sqz_made AS SELECT 1",
    ] {
        assert!(ai.read(sql).await.is_err(), "ran: {sql}");
    }
    // Still usable after a refusal: nothing was left open.
    let rows = ai
        .read("SELECT count(*) FROM public.sqz_keep")
        .await
        .unwrap();
    assert_eq!(
        rows.rows.first().unwrap().first().unwrap().as_deref(),
        Some("2")
    );
    let made = db
        .query_one("SELECT to_regclass('public.sqz_made') IS NULL", &[])
        .await
        .unwrap();
    assert!(made.get::<_, bool>(0));
    let seq = db
        .query_one("SELECT is_called FROM public.sqz_seq", &[])
        .await
        .unwrap();
    assert!(!seq.get::<_, bool>(0), "the sequence was never advanced");
}

#[tokio::test]
async fn the_ai_cannot_act_on_the_server() {
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    for (sql, function) in [
        (
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity",
            "pg_terminate_backend",
        ),
        ("select PG_CATALOG.PG_ADVISORY_LOCK(42)", "pg_advisory_lock"),
        ("SELECT \"pg_reload_conf\"()", "pg_reload_conf"),
        (
            "SELECT set_config('statement_timeout', '0', false)",
            "set_config",
        ),
        (
            "SELECT * FROM (SELECT pg_cancel_backend(1)) x",
            "pg_cancel_backend",
        ),
        (
            "SELECT query_to_xml('select 1', true, true, '')",
            "query_to_xml",
        ),
    ] {
        match ai.read(sql).await {
            Err(Error::Refused(Refused::ServerAction(name))) => {
                assert_eq!(name.to_ascii_lowercase(), function, "{sql}");
            }
            other => panic!("{sql}: expected a refusal, got {other:?}"),
        }
    }
    let locks = admin()
        .await
        .query_one(
            // Key 42, the lock the AI asked for; other tests take their own.
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = 42",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(locks.get::<_, i64>(0), 0);
}

#[tokio::test]
async fn the_ai_is_stopped_by_the_timeout() {
    let mut server = server().await;
    let limits = Limits::default().with_statement_timeout(Duration::from_millis(200));
    let mut ai = server.ai_session(AiAccess::Read, limits).unwrap();
    let error = ai.read("SELECT pg_sleep(5)").await.unwrap_err();
    assert!(error.to_string().contains("statement timeout"), "{error}");
    let rows = ai
        .read("SELECT current_setting('statement_timeout')")
        .await
        .unwrap();
    assert_eq!(rows.rows.len(), 1);
}

/// Setup for the AI login tests.
#[cfg(test)]
mod login {
    use super::setup::{admin, options, server};
    use sequelizer_pg::AiLoginSpec;

    /// Two fresh schemas, `sqz_<tag>_a` and `sqz_<tag>_b`, each with a table of
    /// two rows, and no role `sqz_ai_<tag>`. Each test has its own tag, as
    /// roles belong to the whole server and tests run at once.
    pub async fn login_fixture(tag: &str) -> tokio_postgres::Client {
        let db = admin().await;
        let role = format!("sqz_ai_{tag}");
        db.batch_execute(&format!(
            "DO $$ BEGIN
               -- The same lock apply_ai_login takes: both rewrite the database's ACL.
               PERFORM pg_advisory_xact_lock(hashtext('sequelizer.ai_login'));
               IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') THEN
                 EXECUTE 'DROP OWNED BY {role}'; EXECUTE 'DROP ROLE {role}';
               END IF;
             END $$;
             DROP SCHEMA IF EXISTS sqz_{tag}_a CASCADE; DROP SCHEMA IF EXISTS sqz_{tag}_b CASCADE;
             CREATE SCHEMA sqz_{tag}_a; CREATE SCHEMA sqz_{tag}_b;
             CREATE TABLE sqz_{tag}_a.t (id int); INSERT INTO sqz_{tag}_a.t VALUES (1), (2);
             CREATE TABLE sqz_{tag}_b.t (id int); INSERT INTO sqz_{tag}_b.t VALUES (1), (2);"
        ))
        .await
        .unwrap();
        db
    }

    /// Creates or updates the AI login for `tag` with `schemas`, as the
    /// person (a superuser here), and returns how to log in as it.
    pub async fn give_ai_login(
        tag: &str,
        schemas: &[&str],
        password: &str,
    ) -> sequelizer_pg::AiLoginPlan {
        let role = format!("sqz_ai_{tag}");
        let spec = AiLoginSpec::new(schemas).with_role(&role);
        let mut person = server().await;
        let plan = person.plan_ai_login(&spec, password).await.unwrap();
        person.apply_ai_login(&plan).await.unwrap();
        plan
    }

    pub fn as_ai<'a>(role: &'a str, password: &'a str) -> sequelizer_pg::ConnectOptions<'a> {
        options().with_user(role).with_password(password)
    }
}

use login::{as_ai, give_ai_login, login_fixture};

#[tokio::test]
async fn the_ai_login_reads_only_what_it_was_given() {
    let db = login_fixture("l1").await;
    let password = new_password().unwrap();
    let plan = give_ai_login("l1", &["sqz_l1_a"], &password).await;
    assert!(plan.creates());

    let mut ai = AiServer::connect(&as_ai("sqz_ai_l1", &password))
        .await
        .unwrap();
    assert!(ai.warnings().iter().all(|w| !w.blocks()));
    let catalog = ai.server().catalog().await.unwrap();
    assert!(catalog.get(&Name::new("sqz_l1_a", "t")).is_some());
    assert!(
        catalog.get(&Name::new("sqz_l1_b", "t")).is_some(),
        "the catalog lists names; reading rows is what is limited"
    );

    let mut session = ai.session(AiAccess::Read, Limits::default()).unwrap();
    let rows = session
        .read("SELECT count(*) FROM sqz_l1_a.t")
        .await
        .unwrap();
    assert_eq!(
        rows.rows.first().unwrap().first().unwrap().as_deref(),
        Some("2")
    );
    let denied = session.read("SELECT * FROM sqz_l1_b.t").await.unwrap_err();
    assert!(denied.to_string().contains("permission denied"), "{denied}");

    // Straight past Sequelizer's checks, on a plain connection as the AI's
    // login: the database itself still says no.
    let url = format!(
        "host=127.0.0.1 port={} user=sqz_ai_l1 password={password} dbname=postgres",
        setup::port()
    );
    let (raw, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);
    let pid: i32 = db
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    for sql in [
        "SET default_transaction_read_only = off; DELETE FROM sqz_l1_a.t".to_owned(),
        "SET default_transaction_read_only = off; CREATE TABLE sqz_l1_a.made (id int)".to_owned(),
        format!("SELECT pg_terminate_backend({pid})"),
        "SET default_transaction_read_only = off; DROP TABLE sqz_l1_a.t".to_owned(),
    ] {
        assert!(
            raw.batch_execute(&sql).await.is_err(),
            "the AI's login ran: {sql}"
        );
    }
    let left: i64 = db
        .query_one("SELECT count(*) FROM sqz_l1_a.t", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 2);
    assert!(!db.is_closed(), "the person's session was not ended");
}

#[tokio::test]
async fn updating_the_login_takes_away_schemas_no_longer_chosen() {
    let _db = login_fixture("l2").await;
    let password = new_password().unwrap();
    give_ai_login("l2", &["sqz_l2_a", "sqz_l2_b"], &password).await;
    let plan = give_ai_login("l2", &["sqz_l2_a"], &password).await;
    assert!(!plan.creates());
    assert!(
        plan.shown()
            .contains("REVOKE SELECT ON ALL TABLES IN SCHEMA \"sqz_l2_b\"")
    );
    assert!(!plan.shown().contains(&*password));

    let mut ai = AiServer::connect(&as_ai("sqz_ai_l2", &password))
        .await
        .unwrap();
    let mut session = ai.session(AiAccess::Read, Limits::default()).unwrap();
    assert!(session.read("SELECT * FROM sqz_l2_a.t").await.is_ok());
    assert!(session.read("SELECT * FROM sqz_l2_b.t").await.is_err());
}

#[tokio::test]
async fn a_login_that_can_do_more_than_read_is_refused() {
    let db = login_fixture("l3").await;
    let password = new_password().unwrap();
    give_ai_login("l3", &["sqz_l3_a"], &password).await;

    db.batch_execute("GRANT INSERT ON sqz_l3_a.t TO sqz_ai_l3")
        .await
        .unwrap();
    let refused = AiServer::connect(&as_ai("sqz_ai_l3", &password))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, Error::Refused(Refused::UnsafeLogin(p)) if p.contains(&LoginProblem::Writes { tables: 1 })),
        "{refused}"
    );

    db.batch_execute(
        "REVOKE INSERT ON sqz_l3_a.t FROM sqz_ai_l3; GRANT pg_signal_backend TO sqz_ai_l3",
    )
    .await
    .unwrap();
    let refused = AiServer::connect(&as_ai("sqz_ai_l3", &password))
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("member of pg_signal_backend"),
        "{refused}"
    );

    db.batch_execute("REVOKE pg_signal_backend FROM sqz_ai_l3; ALTER ROLE sqz_ai_l3 RESET default_transaction_read_only")
        .await
        .unwrap();
    let refused = AiServer::connect(&as_ai("sqz_ai_l3", &password))
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("not read-only by default"),
        "{refused}"
    );
}

#[tokio::test]
async fn the_persons_own_login_is_not_an_ai_login() {
    let refused = AiServer::connect(&options()).await.unwrap_err();
    assert!(
        matches!(&refused, Error::Refused(Refused::UnsafeLogin(p)) if p.contains(&LoginProblem::Superuser)),
        "{refused}"
    );
}

#[tokio::test]
async fn a_failed_read_explains_itself() {
    // The plan, cursor and settings go out together; when the query is
    // wrong, the error must be the server's reason, not the "transaction is
    // aborted" the statements after it get.
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    for _ in 0..20 {
        let error = ai
            .read("SELECT * FROM sqz_no_such_table")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not exist"), "{error}");
    }
}

#[tokio::test]
async fn results_are_read_in_windows_in_any_order() {
    let mut server = server().await;
    let sql = "SELECT g AS n, repeat('x', g % 5) AS s, NULLIF(g % 3, 0) AS maybe \
               FROM generate_series(1, 1000) g ORDER BY g";
    let Outcome::Rows(open) = server.run(sql, 100).await.unwrap() else {
        panic!("a query gives rows");
    };
    let names: Vec<&str> = open.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["n", "s", "maybe"]);
    assert!(open.columns[0].numeric && !open.columns[1].numeric);
    assert_eq!(open.first.rows(), 100);
    assert_eq!(open.len, None, "the end is not known yet");

    let n = |page: &sequelizer_pg::Page, row| match page.cell(row, 0) {
        Some(Cell::Text { text, .. }) => text.parse::<u64>().unwrap(),
        other => panic!("{other:?}"),
    };
    let middle = server.fetch(500, 10, 3).await.unwrap();
    assert_eq!((middle.start, middle.rows(), n(&middle, 0)), (500, 10, 501));
    // Backwards works too: the cursor scrolls.
    let earlier = server.fetch(100, 5, 3).await.unwrap();
    assert_eq!(n(&earlier, 0), 101);
    assert_eq!(earlier.cell(1, 2), Some(Cell::Null), "102 % 3 = 0 is NULL");
    let end = server.fetch(995, 10, 3).await.unwrap();
    assert_eq!(end.rows(), 5, "fewer rows at the end");
    assert_eq!(server.count_rows().await.unwrap(), 1000);

    // Closing ends our transaction: seen from another connection, the
    // session is idle, not idle in transaction.
    server.close_rows().await.unwrap();
    assert!(!server.has_open_rows());
    let Outcome::Rows(pid) = server.run("SELECT pg_backend_pid()", 1).await.unwrap() else {
        panic!("rows");
    };
    let Some(Cell::Text { text: pid, .. }) = pid.first.cell(0, 0) else {
        panic!("a pid");
    };
    let pid: i32 = pid.parse().unwrap();
    server.close_rows().await.unwrap();
    let state: String = admin()
        .await
        .query_one("SELECT state FROM pg_stat_activity WHERE pid = $1", &[&pid])
        .await
        .unwrap()
        .get(0);
    assert_eq!(state, "idle");
}

#[tokio::test]
async fn a_second_statement_hidden_in_a_query_never_runs() {
    let mut server = server().await;
    let admin = admin().await;
    admin
        .batch_execute("DROP TABLE IF EXISTS sqz_never")
        .await
        .unwrap();
    let error = server
        .run("SELECT 1; CREATE TABLE sqz_never ()", 10)
        .await
        .unwrap_err();
    assert_eq!(error.sql_state(), Some("42601"), "{error}");
    let exists: bool = admin
        .query_one("SELECT to_regclass('sqz_never') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(!exists);
    // The connection is clean afterwards.
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

#[tokio::test]
async fn an_error_while_reading_leaves_the_persons_transaction_alive() {
    let mut server = server().await;
    server.run("BEGIN", 10).await.unwrap();
    server
        .run("CREATE TEMP TABLE kept (x int)", 10)
        .await
        .unwrap();
    server.run("INSERT INTO kept VALUES (1)", 10).await.unwrap();
    let error = server
        .run("SELECT 1 / (x - 1) FROM kept", 10)
        .await
        .unwrap_err();
    assert_eq!(error.sql_state(), Some("22012"), "{error}");
    // Still inside their transaction, with their work.
    let Outcome::Rows(rows) = server.run("SELECT count(*) FROM kept", 10).await.unwrap() else {
        panic!("rows");
    };
    assert_eq!(
        rows.first.cell(0, 0),
        Some(Cell::Text {
            text: "1",
            cut: false
        })
    );
    server.close_rows().await.unwrap();
    server.run("ROLLBACK", 10).await.unwrap();
}

#[tokio::test]
async fn a_query_a_cursor_cannot_hold_runs_once_as_written() {
    let mut server = server().await;
    server
        .run("CREATE TEMP TABLE once (x int)", 10)
        .await
        .unwrap();
    let Outcome::Rows(rows) = server
        .run(
            "WITH added AS (INSERT INTO once VALUES (7) RETURNING x) SELECT x FROM added",
            10,
        )
        .await
        .unwrap()
    else {
        panic!("rows");
    };
    assert_eq!(
        rows.first.cell(0, 0),
        Some(Cell::Text {
            text: "7",
            cut: false
        })
    );
    let Outcome::Rows(count) = server.run("SELECT count(*) FROM once", 10).await.unwrap() else {
        panic!("rows");
    };
    assert_eq!(
        count.first.cell(0, 0),
        Some(Cell::Text {
            text: "1",
            cut: false
        })
    );
}

#[tokio::test]
async fn a_running_statement_can_be_cancelled_from_another_task() {
    let mut server = server().await;
    let canceller = server.canceller();
    let started = std::time::Instant::now();
    let (ran, stopped) = tokio::join!(server.run("SELECT pg_sleep(30)", 10), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        canceller.cancel().await
    });
    stopped.unwrap();
    let error = ran.unwrap_err();
    assert_eq!(error.sql_state(), Some("57014"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // The connection is usable afterwards.
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

#[tokio::test]
async fn errors_say_where_in_the_statement() {
    let mut server = server().await;
    let sql = "SELECT 1 FROM no_such_table_here";
    let error = server.run(sql, 10).await.unwrap_err();
    assert_eq!(error.position(), sql.find("no_such"), "{error}");
}

#[tokio::test]
async fn an_error_position_counts_characters_not_bytes() {
    let mut server = server().await;
    // "café" is five bytes but four characters.
    let sql = "SELECT 'café', no_such_column_here";
    let error = server.run(sql, 10).await.unwrap_err();
    let characters = sql[..sql.find("no_such").unwrap()].chars().count();
    assert_eq!(error.position(), Some(characters), "{error}");
}

#[tokio::test]
async fn the_servers_hint_is_kept() {
    let mut server = server().await;
    let error = server
        .run("SELECT relnme FROM pg_class", 10)
        .await
        .unwrap_err();
    assert_eq!(error.sql_state(), Some("42703"), "{error}");
    let hint = error.hint().unwrap_or_default();
    assert!(hint.contains("relname"), "hint: {hint:?}");
}

/// What connecting reports, for each way it commonly fails.
#[tokio::test]
async fn a_failed_connect_says_why_in_engine_neutral_terms() {
    let problem = |result: Result<Server, Error>| result.map(|_| ()).unwrap_err().connect_problem();

    let no_password = setup::without_password();
    let missing = Server::connect(&no_password).await.map(|_| ()).unwrap_err();
    assert_eq!(missing.connect_problem(), ConnectProblem::PasswordNeeded);
    assert!(
        missing.to_string().contains("password missing"),
        "{missing}"
    );

    let wrong_password = options().with_password("not-the-password");
    assert_eq!(
        problem(Server::connect(&wrong_password).await),
        ConnectProblem::PasswordRefused
    );

    assert_eq!(
        problem(Server::connect(&options_for("no_such_database_here")).await),
        ConnectProblem::NoSuchDatabase
    );

    // A role that exists but may not log in.
    let admin = admin().await;
    admin
        .batch_execute(
            "DROP ROLE IF EXISTS sequelizer_nologin;
             CREATE ROLE sequelizer_nologin NOLOGIN PASSWORD 'sqz';",
        )
        .await
        .unwrap();
    let nologin = options().with_user("sequelizer_nologin");
    assert_eq!(
        problem(Server::connect(&nologin).await),
        ConnectProblem::NotAllowed
    );
    admin
        .batch_execute("DROP ROLE sequelizer_nologin")
        .await
        .unwrap();

    // Port 9 on this Mac: nothing listens there.
    let closed = options().with_port(9);
    assert_eq!(
        problem(Server::connect(&closed).await),
        ConnectProblem::Unreachable
    );

    // `.invalid` never resolves (RFC 2606).
    let nowhere =
        sequelizer_pg::ConnectOptions::new("db.sequelizer.invalid", "postgres", "postgres")
            .with_port(setup::port())
            .with_tls(Tls::Off);
    assert_eq!(
        problem(Server::connect(&nowhere).await),
        ConnectProblem::UnknownHost
    );

    // The test servers' certificate is self-signed, so verifying it fails.
    let verify = options().with_tls(Tls::VerifyFull);
    assert_eq!(problem(Server::connect(&verify).await), ConnectProblem::Tls);
}
