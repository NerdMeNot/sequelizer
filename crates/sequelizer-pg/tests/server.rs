//! Against a real PostgreSQL. Built only with `--features server-tests`;
//! the server is at `127.0.0.1:$SEQUELIZER_PG_PORT`, user and database `postgres`,
//! password `sqz`, with TLS on and a self-signed certificate.
//!
//! ```sh
//! SEQUELIZER_PG_PORT=5514 cargo test -p sequelizer-pg --features server-tests
//! ```

use std::time::Duration;

use sequelizer_context::{Name, TableKind};
use sequelizer_engine::way::{Proxy, ProxyKind, Way};
use sequelizer_engine::{
    AiAccess, AiScope, ConnectProblem, Level, Listing, Marked, MarkedColumn, ObjectKind, Personal,
    Step, Transaction, Version,
};
use sequelizer_pg::{AiSession, Cell, Error, Limits, Outcome, Refused, Server, Tls};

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

/// 80 MB returned by a statement that can't run again: it finishes, its
/// rows are counted, and only so many are kept, where all were, twice.
#[tokio::test]
async fn what_a_statement_returns_is_kept_up_to_a_limit() {
    let mut server = server().await;
    server
        .run("CREATE TEMP TABLE wide (a text)", 200)
        .await
        .unwrap();
    let sql = "INSERT INTO wide SELECT repeat('x', 4000) FROM generate_series(1, 20000) \
               RETURNING a";
    let Outcome::Rows(rows) = server.run(sql, 200).await.unwrap() else {
        panic!("rows");
    };
    assert_eq!(rows.len, Some(20_000));
    let kept = rows.first.rows();
    assert!((200..20_000).contains(&kept), "{kept}");
    assert!(rows.first.weight() <= 70 * 1024 * 1024);
    let error = server.fetch(19_000, 200, 1).await.unwrap_err();
    assert!(error.to_string().contains("ran once"), "{error}");
    // All of it was written, and what comes next is another matter.
    let Outcome::Rows(rows) = server.run("SELECT count(*) FROM wide", 1).await.unwrap() else {
        panic!("rows");
    };
    let count = Cell::Text {
        text: "20000",
        cut: false,
    };
    assert_eq!(rows.first.cell(0, 0), Some(count));
}

#[tokio::test]
async fn connects_and_knows_the_version() {
    let server = server().await;
    assert!(server.version() >= Version::new(14, 0));
    assert!(server.capabilities().has_schemas());
    assert!(server.is_open());
}

#[tokio::test]
async fn a_statement_that_touches_no_rows_is_only_done() {
    let mut server = server().await;
    for (sql, touched) in [
        ("CREATE TEMP TABLE sqz_done (id int)", None),
        ("GRANT SELECT ON sqz_done TO pg_monitor", None),
        ("VACUUM (ANALYZE) sqz_done", None),
        ("DELETE FROM sqz_done", Some(0)),
        ("INSERT INTO sqz_done VALUES (1), (2)", Some(2)),
    ] {
        let Outcome::Done { rows } = server.run(sql, 1).await.unwrap() else {
            panic!("{sql} returns no rows");
        };
        assert_eq!(rows, touched, "{sql}");
    }
}

#[tokio::test]
async fn says_at_once_when_the_server_ends_the_connection() {
    let mut server = server().await;
    let mut ended = server.ended();
    assert!(!*ended.borrow());
    let Outcome::Rows(pid) = server.run("SELECT pg_backend_pid()", 1).await.unwrap() else {
        panic!("expected rows");
    };
    let Some(Cell::Text { text: pid, .. }) = pid.first.cell(0, 0) else {
        panic!("a pid");
    };
    let pid: i32 = pid.parse().unwrap();
    admin()
        .await
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();
    // Nothing asked of the connection: the end is noticed by itself.
    tokio::time::timeout(Duration::from_secs(10), ended.wait_for(|ended| *ended))
        .await
        .expect("the end was noticed in time")
        .unwrap();
    assert!(!server.is_open());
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
         CREATE VIEW sqz_cat.totals AS SELECT region, sum(total) AS total
             FROM sqz_cat.orders GROUP BY 1;
         CREATE MATERIALIZED VIEW sqz_cat.kept AS SELECT id FROM sqz_cat.orders;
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

    let totals = catalog.get(&Name::new("sqz_cat", "totals")).unwrap();
    assert_eq!((totals.kind, totals.columns.len()), (TableKind::View, 2));
    assert_eq!(totals.row_estimate, None, "a view has no rows of its own");
    let kept = catalog.get(&Name::new("sqz_cat", "kept")).unwrap();
    assert_eq!(kept.kind, TableKind::Kept);
    assert!(catalog.tables().iter().all(|t| t.kind == TableKind::Table));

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

    // A view counts; a kept one read again is still the same view.
    db.batch_execute("CREATE MATERIALIZED VIEW sqz_fp.kept AS SELECT id FROM sqz_fp.t")
        .await
        .unwrap();
    let viewed = server.fingerprint().await.unwrap();
    db.batch_execute("REFRESH MATERIALIZED VIEW sqz_fp.kept")
        .await
        .unwrap();
    assert_eq!(server.fingerprint().await.unwrap(), viewed);
    db.batch_execute("CREATE VIEW sqz_fp.v AS SELECT id FROM sqz_fp.t")
        .await
        .unwrap();
    assert_ne!(server.fingerprint().await.unwrap(), viewed);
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

/// A schema with personal columns in every place one can hide: a table,
/// a view, a partitioned table, a function, materialized views, and
/// extended statistics.
const PII_SCHEMA: &str = "DROP SCHEMA IF EXISTS sqz_pii CASCADE;
         CREATE SCHEMA sqz_pii;
         CREATE TABLE sqz_pii.customers (id int PRIMARY KEY, name text, \"E-mail\" text);
         COMMENT ON COLUMN sqz_pii.customers.\"E-mail\" IS 'Where receipts go [pii]';
         CREATE TABLE sqz_pii.orders (id int, customer_id int, total int);
         INSERT INTO sqz_pii.customers VALUES (1, 'Ada', 'ada@x.com'), (2, 'Bo', NULL);
         INSERT INTO sqz_pii.orders VALUES (10, 1, 5), (11, 2, 7);
         CREATE VIEW sqz_pii.contacts AS SELECT id, \"E-mail\" AS mail FROM sqz_pii.customers;
         CREATE TABLE sqz_pii.people (id int, name text, email text) PARTITION BY RANGE (id);
         COMMENT ON COLUMN sqz_pii.people.email IS '[pii]';
         CREATE TABLE sqz_pii.people_a PARTITION OF sqz_pii.people FOR VALUES FROM (0) TO (10);
         CREATE TABLE sqz_pii.people_b PARTITION OF sqz_pii.people FOR VALUES FROM (10) TO (20);
         INSERT INTO sqz_pii.people VALUES (1, 'Ada', 'ada@x.com'), (11, 'Bo', 'bo@x.com');
         CREATE FUNCTION sqz_pii.mail_of(int) RETURNS text LANGUAGE plpgsql STABLE AS
           $$ BEGIN RETURN (SELECT \"E-mail\" FROM sqz_pii.customers WHERE id = $1); END $$;
         CREATE MATERIALIZED VIEW sqz_pii.mailing AS SELECT id, \"E-mail\" AS address FROM sqz_pii.customers;
         CREATE MATERIALIZED VIEW sqz_pii.mailing_again AS SELECT address FROM sqz_pii.mailing;
         CREATE STATISTICS sqz_pii.pair (mcv) ON name, \"E-mail\" FROM sqz_pii.customers;
         ANALYZE sqz_pii.customers;";

/// Materialized views built from a personal column.
#[cfg(test)]
async fn copies_are_withheld(ai: &mut AiSession<'_>) {
    // A materialized view built from it holds copies, and which column
    // came from which isn't in the catalog: all of its columns are
    // withheld, and so are those of one built from that. Counting works.
    let copied = ai
        .read_as("SELECT id, address FROM sqz_pii.mailing", Personal::Never)
        .await
        .unwrap();
    assert!(copied.columns.is_empty(), "{copied:?}");
    assert_eq!(copied.withheld.len(), 2);
    let counted = ai
        .read_as("SELECT count(*) FROM sqz_pii.mailing", Personal::Never)
        .await
        .unwrap();
    assert_eq!(
        counted.rows.first().unwrap().first().unwrap().as_deref(),
        Some("2")
    );
    let again = ai
        .read_as("SELECT address FROM sqz_pii.mailing_again", Personal::Never)
        .await
        .unwrap();
    assert!(again.columns.is_empty(), "{again:?}");
}

/// The ways a personal value could be worked out of a read, each refused.
#[cfg(test)]
async fn every_way_round_is_refused(ai: &mut AiSession<'_>) {
    for sql in [
        "SELECT lower(\"E-mail\") FROM sqz_pii.customers",
        "SELECT count(DISTINCT \"E-mail\") FROM sqz_pii.customers",
        "SELECT row_to_json(c) FROM sqz_pii.customers c",
        "SELECT c::text FROM sqz_pii.customers c",
        "SELECT x.m FROM (SELECT \"E-mail\" || '' AS m FROM sqz_pii.customers) x",
        "WITH m AS MATERIALIZED (SELECT \"E-mail\" AS m FROM sqz_pii.customers) SELECT m FROM m",
        "SELECT most_common_vals::text FROM pg_stats WHERE schemaname = 'sqz_pii'",
        "SELECT name FROM sqz_pii.customers UNION ALL SELECT \"E-mail\" FROM sqz_pii.customers",
        "SELECT name FROM sqz_pii.customers UNION SELECT \"E-mail\" FROM sqz_pii.customers",
        "SELECT (SELECT \"E-mail\" FROM sqz_pii.customers WHERE id = 1)",
        "SELECT o.id, (SELECT c.\"E-mail\" FROM sqz_pii.customers c WHERE c.id = o.customer_id) FROM sqz_pii.orders o",
        "SELECT id, lag(\"E-mail\") OVER (ORDER BY id) FROM sqz_pii.customers",
        "SELECT json_agg(c) FROM sqz_pii.customers c",
        "SELECT string_agg(\"E-mail\", ',') FROM sqz_pii.customers",
        "SELECT array[\"E-mail\"] FROM sqz_pii.customers",
        "SELECT o.id, l.m FROM sqz_pii.orders o, LATERAL (SELECT c.\"E-mail\" || '' AS m FROM sqz_pii.customers c WHERE c.id = o.customer_id OFFSET 0) l",
        "SELECT \"E-mail\" IS NOT NULL AND \"E-mail\" LIKE 'a%' FROM sqz_pii.customers",
        "SELECT lower(email) FROM sqz_pii.people",
        "SELECT id, email FROM sqz_pii.people",
        // Probing a value a question at a time.
        "SELECT count(*) FROM sqz_pii.customers WHERE \"E-mail\" LIKE 'a%'",
        "SELECT id FROM sqz_pii.customers WHERE \"E-mail\" = 'ada@x.com'",
        "SELECT id FROM sqz_pii.customers ORDER BY \"E-mail\" LIMIT 1",
        "SELECT mail FROM sqz_pii.contacts ORDER BY mail",
        "SELECT count(*) FROM sqz_pii.customers GROUP BY \"E-mail\"",
        "SELECT o.id FROM sqz_pii.orders o JOIN sqz_pii.customers c ON c.\"E-mail\" = o.id::text",
        "SELECT lower(address) FROM sqz_pii.mailing",
        // A line break in the query's own text, which the written plan
        // breaks its line at, hides nothing.
        "SELECT E'\n' || \"E-mail\" FROM sqz_pii.customers",
        "SELECT id FROM sqz_pii.customers WHERE E'\n' || \"E-mail\" LIKE '%a%'",
        "SELECT lower(\"x\ny\".\"E-mail\") FROM sqz_pii.customers AS \"x\ny\"",
        "SELECT lower(\"user\".\"E-mail\") FROM sqz_pii.customers AS \"user\"",
        // A function's body is not in the plan.
        "SELECT sqz_pii.mail_of(1)",
        "SELECT o.id, sqz_pii.mail_of(o.customer_id) FROM sqz_pii.orders o",
        // Extended statistics keep common values too.
        "SELECT most_common_vals::text FROM pg_stats_ext WHERE statistics_schemaname = 'sqz_pii'",
    ] {
        let refused = ai.read_as(sql, Personal::Never).await;
        assert!(
            matches!(
                refused,
                Err(Error::Refused(
                    Refused::Personal(_)
                        | Refused::Statistics
                        | Refused::Condition(_)
                        | Refused::Function(_)
                        | Refused::DefinedFunction(_)
                ))
            ),
            "{sql}: {refused:?}"
        );
    }
}

/// An extension's functions may run SQL given as text, or call other
/// servers: only those of extensions known to do neither are run.
#[tokio::test]
async fn an_extensions_functions_are_refused_unless_it_is_known_to_be_harmless() {
    let db = admin().await;
    db.batch_execute(
        "CREATE SCHEMA IF NOT EXISTS sqz_extensions;
         CREATE EXTENSION IF NOT EXISTS tablefunc SCHEMA sqz_extensions;
         CREATE EXTENSION IF NOT EXISTS fuzzystrmatch SCHEMA sqz_extensions;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    let hidden = "SELECT * FROM sqz_extensions.crosstab(\
                  'SELECT 1, ''a''::text, ''secret''::text') AS t (id int, a text)";
    let refused = ai.read(hidden).await;
    assert!(
        matches!(&refused, Err(Error::Refused(Refused::DefinedFunction(_)))),
        "{refused:?}"
    );
    let harmless = "SELECT sqz_extensions.levenshtein('abc', 'abd')";
    assert_eq!(
        ai.read(harmless).await.unwrap().rows[0][0].as_deref(),
        Some("1")
    );
}

/// Columns with no `[pii]` comment, marked personal in Sequelizer: kept
/// back as the commented ones are, wherever their values can turn up.
#[tokio::test]
async fn columns_marked_in_sequelizer_are_withheld_like_commented_ones() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_marked CASCADE;
         CREATE SCHEMA sqz_marked;
         CREATE TABLE sqz_marked.customers (id int PRIMARY KEY, \"Full name\" text, city text);
         INSERT INTO sqz_marked.customers VALUES (1, 'Ada', 'Pune'), (2, 'Bo', 'Oslo');
         CREATE VIEW sqz_marked.names AS SELECT id, \"Full name\" AS who FROM sqz_marked.customers;
         CREATE MATERIALIZED VIEW sqz_marked.copied AS SELECT \"Full name\" AS who FROM sqz_marked.customers;
         CREATE TABLE sqz_marked.people (id int, email text) PARTITION BY RANGE (id);
         CREATE TABLE sqz_marked.people_a PARTITION OF sqz_marked.people FOR VALUES FROM (0) TO (10);
         INSERT INTO sqz_marked.people VALUES (1, 'ada@x.com');",
    )
    .await
    .unwrap();
    let mark = |table: &str, column: &str| MarkedColumn {
        schema: "sqz_marked".into(),
        table: table.into(),
        column: column.into(),
    };
    let marked: Marked = [
        mark("customers", "Full name"),
        mark("people", "email"),
        // Gone from this server since it was marked: no harm.
        mark("customers", "maiden_name"),
        mark("nowhere", "email"),
    ]
    .into_iter()
    .collect();
    let mut server = server().await;
    let all = "SELECT * FROM sqz_marked.customers ORDER BY id";

    // Without the marks the server knows of nothing personal.
    let mut plain = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    let read = plain.read_as(all, Personal::Never).await.unwrap();
    assert_eq!(read.columns.len(), 3);

    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap()
        .withholding(marked);
    let never = ai.read_as(all, Personal::Never).await.unwrap();
    assert_eq!(&*never.columns, [Box::from("id"), Box::from("city")]);
    assert_eq!(&*never.withheld, [Box::from("customers.Full name")]);
    let redacted = ai.read_as(all, Personal::Redacted).await.unwrap();
    assert_eq!(redacted.rows[0][1].as_deref(), Some("<redacted>"));
    let sent = ai.read_as(all, Personal::Sent).await.unwrap();
    assert_eq!(sent.rows[0][1].as_deref(), Some("Ada"));

    // Under another name, copied, and in the partition that holds it.
    for sql in [
        "SELECT who FROM sqz_marked.names",
        "SELECT who FROM sqz_marked.copied",
        "SELECT email FROM sqz_marked.people_a",
    ] {
        let read = ai.read_as(sql, Personal::Never).await.unwrap();
        assert!(read.columns.is_empty(), "{sql}: {read:?}");
    }
    for sql in [
        "SELECT lower(\"Full name\") FROM sqz_marked.customers",
        "SELECT c::text FROM sqz_marked.customers c",
        "SELECT lower(who) FROM sqz_marked.names",
        "SELECT id FROM sqz_marked.customers WHERE \"Full name\" LIKE 'A%'",
        "SELECT count(*) FROM sqz_marked.customers GROUP BY \"Full name\"",
        "SELECT lower(email) FROM sqz_marked.people",
        "SELECT most_common_vals::text FROM pg_stats WHERE schemaname = 'sqz_marked'",
    ] {
        let refused = ai.read_as(sql, Personal::Never).await;
        assert!(
            matches!(refused, Err(Error::Refused(_))),
            "{sql}: {refused:?}"
        );
    }
    let timed = ai
        .explain_analyze(
            "SELECT id FROM sqz_marked.customers WHERE \"Full name\" = 'Ada'",
            Personal::Never,
        )
        .await;
    assert!(matches!(timed, Err(Error::Refused(_))), "{timed:?}");
    // What isn't marked reads as before.
    let cities = ai
        .read_as(
            "SELECT city, count(*) FROM sqz_marked.customers GROUP BY city",
            Personal::Never,
        )
        .await
        .unwrap();
    assert_eq!(cities.rows.len(), 2);
}

#[tokio::test]
async fn personal_columns_are_withheld_or_the_query_refused() {
    let db = admin().await;
    db.batch_execute(PII_SCHEMA).await.unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();

    let never = ai
        .read_as(
            "SELECT * FROM sqz_pii.customers ORDER BY id",
            Personal::Never,
        )
        .await
        .unwrap();
    assert_eq!(&*never.columns, [Box::from("id"), Box::from("name")]);
    assert_eq!(&*never.withheld, [Box::from("customers.E-mail")]);
    assert_eq!(never.rows.first().unwrap().len(), 2);

    let redacted = ai
        .read_as(
            "SELECT c.\"E-mail\" FROM sqz_pii.customers c ORDER BY c.id",
            Personal::Redacted,
        )
        .await
        .unwrap();
    assert_eq!(
        redacted.rows.first().unwrap().first().unwrap().as_deref(),
        Some("<redacted>")
    );
    assert_eq!(redacted.rows.get(1).unwrap().first().unwrap(), &None);

    // Through a view: still withheld, never leaked.
    let view = ai
        .read_as("SELECT mail FROM sqz_pii.contacts", Personal::Never)
        .await
        .unwrap();
    assert!(view.columns.is_empty(), "{view:?}");

    copies_are_withheld(&mut ai).await;

    // Filters on other columns, and joins on them, are fine.
    let counted = ai
        .read_as(
            "SELECT count(*) FROM sqz_pii.customers WHERE name LIKE 'A%'",
            Personal::Never,
        )
        .await
        .unwrap();
    assert_eq!(
        counted.rows.first().unwrap().first().unwrap().as_deref(),
        Some("1")
    );
    let joined = ai
        .read_as(
            "SELECT o.id, c.name FROM sqz_pii.orders o JOIN sqz_pii.customers c ON c.id = o.customer_id",
            Personal::Never,
        )
        .await
        .unwrap();
    assert!(joined.withheld.is_empty());

    every_way_round_is_refused(&mut ai).await;
    // A partitioned table's other columns read as usual.
    let names = ai
        .read_as(
            "SELECT id, name FROM sqz_pii.people ORDER BY id",
            Personal::Never,
        )
        .await
        .unwrap();
    assert_eq!(names.rows.len(), 2);
    // A partition read on its own keeps its parent's comment.
    let partition = ai
        .read_as("SELECT email FROM sqz_pii.people_b", Personal::Never)
        .await
        .unwrap();
    assert_eq!(&*partition.withheld, [Box::from("people_b.email")]);
    // Sent: as it is.
    let sent = ai
        .read_as(
            "SELECT lower(\"E-mail\") FROM sqz_pii.customers WHERE id = 1",
            Personal::Sent,
        )
        .await
        .unwrap();
    assert_eq!(
        sent.rows.first().unwrap().first().unwrap().as_deref(),
        Some("ada@x.com")
    );

    let plan = ai
        .explain("SELECT * FROM sqz_pii.orders WHERE id = 10")
        .await
        .unwrap();
    assert!(
        plan.iter().any(|line| line.contains("sqz_pii.orders")),
        "{plan:?}"
    );
    assert!(ai.explain("ANALYZE SELECT 1").await.is_err());
    db.batch_execute("DROP SCHEMA sqz_pii CASCADE")
        .await
        .unwrap();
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

/// The AI reads only what its scope names, however the query reaches the
/// rest: a join, a subquery, a view in an allowed schema over one that
/// isn't, a function that reads a table named only when it runs.
#[tokio::test]
async fn the_ai_reads_only_within_its_scope() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_scope_a CASCADE; DROP SCHEMA IF EXISTS sqz_scope_b CASCADE;
         CREATE SCHEMA sqz_scope_a; CREATE SCHEMA sqz_scope_b;
         CREATE TABLE sqz_scope_a.t (id int); INSERT INTO sqz_scope_a.t VALUES (1), (2);
         CREATE TABLE sqz_scope_a.u (id int);
         CREATE TABLE sqz_scope_b.secret (id int, word text); INSERT INTO sqz_scope_b.secret VALUES (1, 'x');
         CREATE VIEW sqz_scope_a.peek AS SELECT word FROM sqz_scope_b.secret;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let scope = AiScope::parse("sqz_scope_a").unwrap();
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap()
        .within(scope);
    let rows = ai.read("SELECT count(*) FROM sqz_scope_a.t").await.unwrap();
    assert_eq!(
        rows.rows.first().unwrap().first().unwrap().as_deref(),
        Some("2")
    );
    // The catalog is names, never rows: always readable.
    assert!(
        ai.read("SELECT relname FROM pg_class LIMIT 1")
            .await
            .is_ok()
    );
    for sql in [
        "SELECT * FROM sqz_scope_b.secret",
        "SELECT t.id FROM sqz_scope_a.t t JOIN sqz_scope_b.secret s USING (id)",
        "SELECT id FROM sqz_scope_a.t WHERE id IN (SELECT id FROM sqz_scope_b.secret)",
        "SELECT * FROM sqz_scope_a.peek",
        "WITH s AS (SELECT * FROM sqz_scope_b.secret) SELECT count(*) FROM s",
    ] {
        for personal in [Personal::Sent, Personal::Never] {
            let refused = ai.read_as(sql, personal).await;
            assert!(
                matches!(&refused, Err(Error::Refused(Refused::OutOfScope(name))) if &**name == "sqz_scope_b.secret"),
                "{sql}: {refused:?}"
            );
        }
        assert!(
            matches!(
                ai.explain(sql).await,
                Err(Error::Refused(Refused::OutOfScope(_)))
            ),
            "{sql}"
        );
    }
    // Read only when they run, so never at all.
    for (sql, function) in [
        (
            "SELECT table_to_xml('sqz_scope_b.secret'::regclass, true, false, '')",
            "table_to_xml",
        ),
        (
            "SELECT * FROM ts_stat('SELECT to_tsvector(word) FROM sqz_scope_b.secret')",
            "ts_stat",
        ),
    ] {
        let refused = ai.read(sql).await;
        assert!(
            matches!(&refused, Err(Error::Refused(Refused::ServerAction(name))) if name.eq_ignore_ascii_case(function)),
            "{sql}: {refused:?}"
        );
    }
    drop(ai);

    // One table, not its schema.
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap()
        .within(AiScope::parse("sqz_scope_a.t").unwrap());
    assert!(ai.read("SELECT * FROM sqz_scope_a.t").await.is_ok());
    assert!(matches!(
        ai.read("SELECT * FROM sqz_scope_a.u").await,
        Err(Error::Refused(Refused::OutOfScope(_)))
    ));
    drop(ai);
    db.batch_execute("DROP SCHEMA sqz_scope_a CASCADE; DROP SCHEMA sqz_scope_b CASCADE")
        .await
        .unwrap();
}

/// The AI runs as the connection's own login, which may be able to do
/// anything: a function defined in the database is refused, whatever its
/// body does, since its body is not in the plan. Here one ends another
/// session; neither the call nor the session's end happens.
#[tokio::test]
async fn a_function_defined_in_the_database_is_never_run_by_the_ai() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_defined CASCADE; CREATE SCHEMA sqz_defined;
         -- PL/pgSQL is never inlined: its body stays out of the plan.
         CREATE FUNCTION sqz_defined.ender(target int) RETURNS boolean
           LANGUAGE plpgsql AS 'BEGIN RETURN pg_terminate_backend(target); END';
         CREATE FUNCTION sqz_defined.twice(n int) RETURNS int
           LANGUAGE plpgsql AS 'BEGIN RETURN n * 2; END';
         -- A SQL function PostgreSQL inlines is in the plan as its body.
         CREATE FUNCTION sqz_defined.thrice(n int) RETURNS int
           LANGUAGE sql IMMUTABLE AS 'SELECT n * 3';",
    )
    .await
    .unwrap();
    let pid: i32 = db
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    for sql in [
        format!("SELECT sqz_defined.ender({pid})"),
        "SELECT sqz_defined.twice(id) FROM generate_series(1, 3) id".to_owned(),
        "SELECT * FROM sqz_defined.twice(2)".to_owned(),
    ] {
        // Personal columns sent or not: the function is refused either way.
        for personal in [Personal::Sent, Personal::Never] {
            let refused = ai.read_as(&sql, personal).await;
            assert!(
                matches!(&refused, Err(Error::Refused(Refused::DefinedFunction(name))) if name.starts_with("sqz_defined.")),
                "{sql}: {refused:?}"
            );
        }
    }
    assert!(!db.is_closed(), "the other session was not ended");
    // Built-in functions still run, and so does a function inlined into
    // the plan, whose body is checked as any query is.
    assert!(
        ai.read("SELECT lower('A'), now() IS NOT NULL")
            .await
            .is_ok()
    );
    assert!(
        ai.read("SELECT sqz_defined.thrice(id) FROM generate_series(1, 3) id")
            .await
            .is_ok()
    );
    db.batch_execute("DROP SCHEMA sqz_defined CASCADE")
        .await
        .unwrap();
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

/// Server-to-client bytes for one connection, counted by a proxy on
/// 127.0.0.1: its port, and the count once the connection ends.
#[cfg(test)]
mod counted {
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::thread;

    use super::setup::port;

    pub fn proxy() -> (u16, thread::JoinHandle<u64>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = listener.local_addr().unwrap().port();
        let counting = thread::spawn(move || {
            let (client, _) = listener.accept().unwrap();
            let server = TcpStream::connect(("127.0.0.1", port())).unwrap();
            let (mut up_from, mut up_to) =
                (client.try_clone().unwrap(), server.try_clone().unwrap());
            let up = thread::spawn(move || {
                std::io::copy(&mut up_from, &mut up_to).ok();
                up_to.shutdown(Shutdown::Write).ok();
            });
            let (mut down_from, mut down_to) = (server, client);
            let bytes = std::io::copy(&mut down_from, &mut down_to).unwrap_or(0);
            down_to.shutdown(Shutdown::Both).ok();
            up.join().unwrap();
            bytes
        });
        (local, counting)
    }
}

/// A query of long values: a page brings each cut on the server, never
/// whole, and marks it cut; short columns, NULLs, order and duplicate
/// names are as the query wrote them.
#[tokio::test]
async fn a_page_of_long_values_brings_them_cut() {
    const ROWS: u64 = 20;
    const EACH: usize = 2_000_000;
    let (proxy, counting) = counted::proxy();
    let mut server = Server::connect(&options().with_port(proxy)).await.unwrap();
    let sql = format!(
        "SELECT g AS id, CASE WHEN g = 3 THEN NULL ELSE repeat('é', {EACH} / 2) END AS body, \
         g AS id FROM generate_series(1, {ROWS}) g ORDER BY g DESC -- newest first"
    );
    let Outcome::Rows(open) = server.run(&sql, 256).await.unwrap() else {
        panic!("a query gives rows");
    };
    let names: Vec<&str> = open.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["id", "body", "id"], "the query's own names");
    assert_eq!(&*open.columns[1].type_name, "text");
    assert_eq!(open.first.rows(), 20);
    assert_eq!(
        open.first.cell(0, 0),
        Some(Cell::Text {
            text: "20",
            cut: false
        })
    );
    assert_eq!(
        open.first.cell(0, 2),
        Some(Cell::Text {
            text: "20",
            cut: false
        })
    );
    let Some(Cell::Text { text, cut }) = open.first.cell(0, 1) else {
        panic!("a long value");
    };
    assert!(cut && text.len() <= sequelizer_pg::results::CELL_LIMIT && text.starts_with("éé"));
    assert_eq!(open.first.cell(17, 1), Some(Cell::Null), "row 3 is NULL");
    // Each cut value is 4,097 characters at most (two bytes each here).
    let bound = 2 * 1024 * 1024;
    assert!(open.first.weight() < bound, "{}", open.first.weight());
    server.close_rows().await.unwrap();
    drop(server);
    let sent = tokio::task::spawn_blocking(move || counting.join().unwrap())
        .await
        .unwrap();
    assert!(
        sent < bound as u64,
        "{sent} bytes came for {ROWS} values of {EACH} bytes: they were sent whole"
    );
}

/// Statements a cut can't wrap still run as written.
#[tokio::test]
async fn queries_the_cut_cannot_wrap_still_run() {
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS public.sqz_cut_wrap; \
         CREATE TABLE public.sqz_cut_wrap (id int, note text)",
    )
    .await
    .unwrap();
    let mut server = server().await;
    // A data-modifying WITH can't sit in a subquery, nor in a cursor.
    let Outcome::Rows(open) = server
        .run(
            "WITH made AS (INSERT INTO public.sqz_cut_wrap VALUES (1, 'a') RETURNING note) \
             SELECT note FROM made",
            10,
        )
        .await
        .unwrap()
    else {
        panic!("rows");
    };
    assert_eq!(
        open.first.cell(0, 0),
        Some(Cell::Text {
            text: "a",
            cut: false
        })
    );
    server.close_rows().await.unwrap();
    // Unnamed columns, a record and VALUES.
    let Outcome::Rows(open) = server
        .run("VALUES (1, 'x', row(2, 'y'))", 10)
        .await
        .unwrap()
    else {
        panic!("rows");
    };
    assert_eq!(
        open.first.cell(0, 1),
        Some(Cell::Text {
            text: "x",
            cut: false
        })
    );
    assert_eq!(
        open.first.cell(0, 2),
        Some(Cell::Text {
            text: "(2,y)",
            cut: false
        })
    );
    server.close_rows().await.unwrap();
    db.batch_execute("DROP TABLE public.sqz_cut_wrap")
        .await
        .unwrap();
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

/// A function that writes is called for every row, not for the first page
/// alone, and what it wrote is there at once for anyone.
#[tokio::test]
async fn a_query_that_writes_runs_to_its_end_and_is_kept() {
    let mut server = server().await;
    for sql in [
        "DROP TABLE IF EXISTS public.sqz_noted",
        "CREATE TABLE public.sqz_noted (n int)",
        "CREATE OR REPLACE FUNCTION public.sqz_note(n int, most int) RETURNS int \
         LANGUAGE plpgsql AS $$ BEGIN \
         IF n > most THEN RAISE EXCEPTION 'too many'; END IF; \
         INSERT INTO public.sqz_noted VALUES (n); RETURN n; END $$",
    ] {
        server.run(sql, 10).await.unwrap();
    }
    let other = self::server().await;
    let noted = async || {
        let rows = other.read_only_rows("SELECT count(*) FROM public.sqz_noted", 1);
        let (_, page) = rows.await.unwrap();
        match page.cell(0, 0) {
            Some(Cell::Text { text, .. }) => text.to_owned(),
            _ => panic!("a count"),
        }
    };
    let asked = "SELECT public.sqz_note(g, 1000) FROM generate_series(1, 1000) g";
    let Outcome::Rows(rows) = server.run(asked, 10).await.unwrap() else {
        panic!("rows");
    };
    assert_eq!((rows.first.rows(), rows.len), (10, Some(1000)));
    assert_eq!(noted().await, "1000");
    let error = server.fetch(10, 10, 1).await.unwrap_err();
    assert!(error.to_string().contains("wrote"), "{error}");
    // Past the first page all the same: none of it is kept.
    let fails = "SELECT public.sqz_note(g, 500) FROM generate_series(1, 1000) g";
    let error = server.run(fails, 10).await.unwrap_err();
    assert!(error.to_string().contains("too many"), "{error}");
    assert_eq!(noted().await, "1000");
    // One that only reads stays on the server, as before.
    let reads = "SELECT n FROM public.sqz_noted ORDER BY n";
    let Outcome::Rows(rows) = server.run(reads, 10).await.unwrap() else {
        panic!("rows");
    };
    assert_eq!(rows.len, None);
    assert_eq!(server.fetch(990, 20, 1).await.unwrap().rows(), 10);
    server.close_rows().await.unwrap();
    for sql in [
        "DROP FUNCTION public.sqz_note(int, int)",
        "DROP TABLE public.sqz_noted",
    ] {
        server.run(sql, 10).await.unwrap();
    }
}

/// The same inside a transaction the person began, whether or not they had
/// written in it before: every row is written, theirs to commit or roll
/// back. A query that only reads stays open to page through.
#[tokio::test]
async fn a_query_that_writes_in_the_persons_transaction_runs_to_its_end() {
    let mut server = server().await;
    for sql in [
        "DROP TABLE IF EXISTS public.sqz_inside",
        "CREATE TABLE public.sqz_inside (n int)",
        "CREATE OR REPLACE FUNCTION public.sqz_inside_note(n int, most int) RETURNS int \
         LANGUAGE plpgsql AS $$ BEGIN \
         IF n > most THEN RAISE EXCEPTION 'too many'; END IF; \
         INSERT INTO public.sqz_inside VALUES (n); RETURN n; END $$",
    ] {
        server.run(sql, 10).await.unwrap();
    }
    let noted = async |server: &mut Server| {
        let count = "SELECT count(*) FROM public.sqz_inside";
        let Outcome::Rows(rows) = server.run(count, 10).await.unwrap() else {
            panic!("rows");
        };
        match rows.first.cell(0, 0) {
            Some(Cell::Text { text, .. }) => text.to_owned(),
            _ => panic!("a count"),
        }
    };
    for (wrote_before, expected) in [(false, "1000"), (true, "1001")] {
        server.run("BEGIN", 10).await.unwrap();
        if wrote_before {
            let one = "INSERT INTO public.sqz_inside VALUES (0)";
            server.run(one, 10).await.unwrap();
        }
        let reads = "SELECT g FROM generate_series(1, 1000) g";
        let Outcome::Rows(rows) = server.run(reads, 10).await.unwrap() else {
            panic!("rows");
        };
        assert_eq!(rows.len, None);
        assert_eq!(server.fetch(990, 20, 1).await.unwrap().rows(), 10);

        let asked = "SELECT public.sqz_inside_note(g, 1000) FROM generate_series(1, 1000) g";
        let Outcome::Rows(rows) = server.run(asked, 10).await.unwrap() else {
            panic!("rows");
        };
        assert_eq!((rows.first.rows(), rows.len), (10, Some(1000)));
        let error = server.fetch(10, 10, 1).await.unwrap_err();
        assert!(error.to_string().contains("wrote"), "{error}");
        assert_eq!(noted(&mut server).await, expected);

        // One that fails past its first page leaves nothing of its own, and
        // their transaction as it was.
        let fails = "SELECT public.sqz_inside_note(g, 500) FROM generate_series(1, 1000) g";
        let error = server.run(fails, 10).await.unwrap_err();
        assert!(error.to_string().contains("too many"), "{error}");
        assert_eq!(noted(&mut server).await, expected);

        server.run("ROLLBACK", 10).await.unwrap();
        assert_eq!(noted(&mut server).await, "0", "theirs to take back");
    }
    for sql in [
        "DROP FUNCTION public.sqz_inside_note(int, int)",
        "DROP TABLE public.sqz_inside",
    ] {
        server.run(sql, 10).await.unwrap();
    }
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

// ---- Connecting step by step, and through an SSH bastion ----
//
// The bastion is scripts/test-servers.sh's: 127.0.0.1:2222, user `tunnel`,
// reaching the servers by container name; its key and host fingerprint are
// in target/test-ssh/.

#[cfg(test)]
mod bastion {
    use std::path::PathBuf;

    use sequelizer_engine::{HostKey, Route, SshKey};

    pub fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-ssh")
    }

    pub fn route() -> Route {
        let key = dir().join("id_ed25519");
        Route::new("127.0.0.1", "tunnel")
            .with_port(2222)
            .with_key(SshKey::File(key.to_str().unwrap().into()))
    }

    /// The bastion's host key, as trusted in Sequelizer.
    pub fn trusted() -> Vec<HostKey> {
        vec![at("127.0.0.1", 2222)]
    }

    /// The same key, of the bastion as it is seen at `host:port`.
    pub fn at(host: &str, port: u16) -> HostKey {
        let text = std::fs::read_to_string(dir().join("host-fingerprint"))
            .expect("run scripts/test-servers.sh: it writes the bastion's fingerprint");
        HostKey {
            host: host.into(),
            port,
            fingerprint: text.trim().into(),
        }
    }

    /// The server under test, by its name on the bastion's network.
    pub fn database_host() -> &'static str {
        // scripts/test-servers.sh names each server by its major version,
        // which is also its port's last two digits.
        match super::setup::port() {
            5514 => "sequelizer-pg14",
            5515 => "sequelizer-pg15",
            5516 => "sequelizer-pg16",
            5517 => "sequelizer-pg17",
            5518 => "sequelizer-pg18",
            other => panic!("no bastion route for port {other}"),
        }
    }
}

#[tokio::test]
async fn a_test_reports_every_step_in_order_and_what_the_login_can_see() {
    let mut steps = Vec::new();
    let tested = sequelizer_pg::test(&options(), &mut |checked| steps.push(checked))
        .await
        .unwrap();
    let order: Vec<Step> = steps.iter().map(|c| c.step).collect();
    // No bastion: no SSH step.
    assert_eq!(
        order,
        [
            Step::Dns,
            Step::Tcp,
            Step::Tls,
            Step::SignIn,
            Step::Version,
            Step::Privileges,
            Step::Extensions,
            Step::Clock
        ]
    );
    assert!(steps.iter().all(|c| c.level != Level::Failed), "{steps:#?}");
    // TLS off is said, not hidden.
    assert_eq!(steps[2].level, Level::Note);
    assert!(steps[0].detail.contains("127.0.0.1"), "{}", steps[0].detail);
    assert!(tested.version >= Version::new(14, 0));
    assert_eq!(tested.reach.len(), 7);
    // The superuser can see every role's sessions and create objects.
    assert_eq!(tested.reach[1].level, Level::Ok, "{:?}", tested.reach[1]);
}

#[tokio::test]
async fn a_test_over_tls_names_the_protocol() {
    let mut steps = Vec::new();
    sequelizer_pg::test(&options().with_tls(Tls::Require), &mut |c| steps.push(c))
        .await
        .unwrap();
    let tls = steps.iter().find(|c| c.step == Step::Tls).unwrap();
    assert_eq!(tls.level, Level::Ok);
    assert!(tls.detail.starts_with("TLSv1."), "{}", tls.detail);
    assert!(tls.detail.contains("not checked"), "{}", tls.detail);
}

#[tokio::test]
async fn a_refused_password_stops_at_sign_in_with_the_servers_words() {
    let mut steps = Vec::new();
    let error = sequelizer_pg::test(&options().with_password("wrong"), &mut |c| steps.push(c))
        .await
        .unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::PasswordRefused);
    let last = steps.last().unwrap();
    assert_eq!((last.step, last.level), (Step::SignIn, Level::Failed));
    assert!(last.error.as_deref().unwrap().contains("28P01"), "{last:?}");
}

#[tokio::test]
async fn an_unknown_host_stops_at_dns() {
    let mut steps = Vec::new();
    let options =
        sequelizer_pg::ConnectOptions::new("no-such-host.invalid", "postgres", "postgres")
            .with_tls(Tls::Off);
    let error = sequelizer_pg::test(&options, &mut |c| steps.push(c))
        .await
        .unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::UnknownHost);
    assert_eq!(steps.len(), 1);
    assert_eq!((steps[0].step, steps[0].level), (Step::Dns, Level::Failed));
    // What was tried, beside why it failed.
    assert_eq!(&*steps[0].detail, "no-such-host.invalid");
}

#[tokio::test]
async fn connects_through_the_bastion_and_cancels_through_it_too() {
    let way = Way::Bastion(bastion::route());
    let trusted = bastion::trusted();
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(&way)
            .with_trusted_hosts(&trusted);
    let mut steps = Vec::new();
    sequelizer_pg::test(&options, &mut |c| steps.push(c))
        .await
        .unwrap();
    let ssh = steps.iter().find(|c| c.step == Step::Ssh).unwrap();
    assert_eq!(ssh.level, Level::Ok);
    assert!(ssh.detail.contains("as tunnel"), "{}", ssh.detail);
    let tcp = steps.iter().find(|c| c.step == Step::Tcp).unwrap();
    assert!(tcp.detail.ends_with("from the bastion"), "{}", tcp.detail);

    let mut server = Server::connect(&options).await.unwrap();
    let canceller = server.canceller();
    let (ran, stopped) = tokio::join!(server.run("SELECT pg_sleep(30)", 10), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        canceller.cancel().await
    });
    stopped.unwrap();
    assert_eq!(ran.unwrap_err().sql_state(), Some("57014"));
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

/// The bastion reached from itself, by the name it has on its own network,
/// stands for one behind another.
#[tokio::test]
async fn a_bastion_behind_another_is_reached_through_it() {
    use sequelizer_engine::{Jump, SshKey};
    let route = sequelizer_engine::Route {
        host: "sequelizer-ssh".into(),
        port: 22,
        ..bastion::route()
    }
    .with_jump(Jump::from_key("tunnel@127.0.0.1:2222"));
    let both = [
        bastion::at("127.0.0.1", 2222),
        bastion::at("sequelizer-ssh", 22),
    ];
    let host = bastion::database_host();
    let way = Way::Bastion(route.clone());
    let mut server = Server::connect(&behind(host, &way, &both)).await.unwrap();
    // A cancel goes the same way.
    let canceller = server.canceller();
    let (ran, stopped) = tokio::join!(server.run("SELECT pg_sleep(30)", 10), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        canceller.cancel().await
    });
    stopped.unwrap();
    assert_eq!(ran.unwrap_err().sql_state(), Some("57014"));
    // Each is trusted by itself, and asked about by its own name.
    for (trusted, unknown) in [(&both[1..], &both[0]), (&both[..1], &both[1])] {
        let error = Server::connect(&behind(host, &way, trusted))
            .await
            .unwrap_err();
        assert_eq!(error.connect_problem(), ConnectProblem::SshHostUnknown);
        assert_eq!(error.unknown_host_key(), Some(unknown));
    }
    let nowhere = Way::Bastion(sequelizer_engine::Route {
        host: "nowhere.invalid".into(),
        ..route.clone()
    });
    let error = Server::connect(&behind(host, &nowhere, &both))
        .await
        .unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::SshJump);
    // The second's password is never told to the first.
    let typed = Way::Bastion(route.with_key(SshKey::Password));
    let options = behind(host, &typed, &both).with_ssh_passphrase("sqz tunnel");
    let error = Server::connect(&options).await.unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::SshKeysOnly);
}

fn behind<'a>(
    host: &'a str,
    way: &'a Way,
    trusted: &'a [sequelizer_engine::HostKey],
) -> sequelizer_pg::ConnectOptions<'a> {
    sequelizer_pg::ConnectOptions::new(host, "postgres", "postgres")
        .with_password("sqz")
        .with_tls(Tls::Require)
        .with_way(way)
        .with_trusted_hosts(trusted)
}

#[tokio::test]
async fn tls_works_inside_the_tunnel() {
    let way = Way::Bastion(bastion::route());
    let trusted = bastion::trusted();
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Require)
            .with_way(&way)
            .with_trusted_hosts(&trusted);
    let server = Server::connect(&options).await.unwrap();
    assert!(server.is_open());
}

#[tokio::test]
async fn a_key_copied_into_sequelizer_signs_in_without_its_file() {
    let key = std::fs::read_to_string(bastion::dir().join("id_ed25519")).unwrap();
    let way = Way::Bastion(
        bastion::route().with_key(sequelizer_engine::SshKey::Kept("id_ed25519".into())),
    );
    let trusted = bastion::trusted();
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(&way)
            .with_trusted_hosts(&trusted);
    let server = Server::connect(&options.with_ssh_key(&key)).await.unwrap();
    assert!(server.is_open());
    // Without its text there is nothing to sign with: said, not a guess.
    let refused = Server::connect(&options).await;
    assert!(refused.is_err_and(|error| error.to_string().contains("choose it again")));
}

#[tokio::test]
async fn an_unknown_bastion_is_refused_with_its_fingerprint() {
    let way = Way::Bastion(bastion::route());
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(&way);
    let mut steps = Vec::new();
    let error = sequelizer_pg::test(&options, &mut |c| steps.push(c))
        .await
        .unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::SshHostUnknown);
    assert_eq!(error.unknown_host_key(), bastion::trusted().first());
    assert_eq!(
        (steps.last().unwrap().step, steps.last().unwrap().level),
        (Step::Ssh, Level::Failed)
    );
    // What was tried, beside why it failed.
    assert_eq!(&*steps.last().unwrap().detail, "127.0.0.1:2222 as tunnel");
}

#[tokio::test]
async fn a_bastion_unlike_the_one_trusted_is_refused_as_changed() {
    let way = Way::Bastion(bastion::route());
    // Another key was trusted for this bastion: this one is not it.
    let trusted = [sequelizer_engine::HostKey {
        fingerprint: "SHA256:not-this-bastions-key".into(),
        ..bastion::at("127.0.0.1", 2222)
    }];
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(&way)
            .with_trusted_hosts(&trusted);
    let error = Server::connect(&options).await.unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::SshHostChanged);
    // Its fingerprint, for the person to check and trust again.
    assert_eq!(error.unknown_host_key(), bastion::trusted().first());
}

#[tokio::test]
async fn a_key_file_locked_with_a_passphrase_signs_in_with_it() {
    let dir = std::env::temp_dir().join(format!("sequelizer-ssh-locked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The bastion's own key, copied and locked: a few rounds, to stay quick.
    let key = dir.join("locked");
    std::fs::copy(bastion::dir().join("id_ed25519"), &key).unwrap();
    let locked = std::process::Command::new("ssh-keygen")
        .args([
            "-q",
            "-p",
            "-a",
            "2",
            "-P",
            "",
            "-N",
            "sqz passphrase",
            "-f",
        ])
        .arg(&key)
        .status()
        .unwrap();
    assert!(locked.success());
    let way = Way::Bastion(bastion::route().with_key(sequelizer_engine::SshKey::File(
        key.to_str().unwrap().into(),
    )));
    let trusted = bastion::trusted();
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(&way)
            .with_trusted_hosts(&trusted);

    let without = Server::connect(&options).await.unwrap_err();
    let wrong = Server::connect(&options.with_ssh_passphrase("not it"))
        .await
        .unwrap_err();
    let right = Server::connect(&options.with_ssh_passphrase("sqz passphrase")).await;
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        without.connect_problem(),
        ConnectProblem::SshPassphraseNeeded,
        "{without}"
    );
    assert_eq!(
        wrong.connect_problem(),
        ConnectProblem::SshPassphraseRefused,
        "{wrong}"
    );
    let mut server = right.unwrap();
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

#[tokio::test]
async fn a_password_signs_in_to_a_bastion_that_takes_one() {
    use sequelizer_engine::{Route, SshKey};

    let trusted = bastion::trusted();
    let as_whom = |user| {
        let route = Route::new("127.0.0.1", user).with_port(2222);
        Way::Bastion(route.with_key(SshKey::Password))
    };
    let (typed, keyed) = (as_whom("typed"), as_whom("tunnel"));
    let through = |way| {
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_password("sqz")
            .with_tls(Tls::Off)
            .with_way(way)
            .with_trusted_hosts(&trusted)
    };
    let options = through(&typed);
    for (options, problem) in [
        (options, ConnectProblem::SshPasswordNeeded),
        (
            options.with_ssh_passphrase("not it"),
            ConnectProblem::SshPasswordRefused,
        ),
        (
            through(&keyed).with_ssh_passphrase("sqz tunnel"),
            ConnectProblem::SshKeysOnly,
        ),
    ] {
        let error = Server::connect(&options).await.unwrap_err();
        assert_eq!(error.connect_problem(), problem, "{error}");
        assert!(!error.to_string().contains("sqz tunnel"));
    }
    let right = options.with_ssh_passphrase("sqz tunnel");
    let mut server = Server::connect(&right).await.unwrap();
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

/// A SOCKS 5 proxy that connects to this test's server, whatever name it is
/// asked for: the port it is at, and the names.
async fn proxy() -> std::io::Result<(u16, tokio::sync::mpsc::UnboundedReceiver<String>)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let (names, asked) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut here, _)) = listener.accept().await {
            let names = names.clone();
            tokio::spawn(async move {
                here.read_exact(&mut [0; 3]).await?;
                here.write_all(&[5, 0]).await?;
                let mut head = [0; 5];
                here.read_exact(&mut head).await?;
                let mut name = vec![0; usize::from(head[4]) + 2];
                here.read_exact(&mut name).await?;
                name.truncate(usize::from(head[4]));
                names.send(String::from_utf8_lossy(&name).into()).ok();
                let mut there =
                    tokio::net::TcpStream::connect(("127.0.0.1", setup::port())).await?;
                here.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                tokio::io::copy_bidirectional(&mut here, &mut there).await
            });
        }
    });
    Ok((port, asked))
}

#[tokio::test]
async fn a_server_only_a_proxy_can_find_is_reached_and_stopped_through_it() {
    let (port, mut asked) = proxy().await.unwrap();
    let way = |port| {
        Way::Proxy(Proxy {
            kind: ProxyKind::Socks,
            host: "127.0.0.1".into(),
            port,
            user: None,
        })
    };
    let through = way(port);
    let options = sequelizer_pg::ConnectOptions::new("db.shop.internal", "postgres", "postgres")
        .with_password("sqz")
        .with_tls(Tls::Require)
        .with_way(&through);
    let mut steps = Vec::new();
    sequelizer_pg::test(&options, &mut |checked| steps.push(checked))
        .await
        .unwrap();
    let order: Vec<Step> = steps.iter().take(4).map(|c| c.step).collect();
    assert_eq!(order, [Step::Dns, Step::Through, Step::Tcp, Step::Tls]);

    let mut server = Server::connect(&options).await.unwrap();
    let cancel = server.canceller();
    let (ran, ()) = tokio::join!(server.run("SELECT pg_sleep(30)", 1), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel().await.unwrap();
    });
    assert!(ran.unwrap_err().to_string().contains("cancel"));
    // Each went to it by the server's own name, never looked up here.
    while let Ok(name) = asked.try_recv() {
        assert_eq!(name, "db.shop.internal");
    }
    let nobody = way(1);
    let error = Server::connect(&options.with_way(&nobody)).await;
    assert_eq!(
        error.unwrap_err().connect_problem(),
        ConnectProblem::Unreachable
    );
}

/// The server's socket, here and on the bastion. Encryption asked for is
/// left out, as `PostgreSQL` has none on a socket.
#[tokio::test]
async fn a_socket_is_connected_to_here_and_through_a_bastion() {
    let folder = std::env::temp_dir().join(format!("sqz-pg-socket-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(".s.PGSQL.6000");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let serving = tokio::spawn(async move {
        while let Ok((mut here, _)) = listener.accept().await {
            tokio::spawn(async move {
                let port = setup::port();
                let mut there = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                tokio::io::copy_bidirectional(&mut here, &mut there)
                    .await
                    .ok();
            });
        }
    });
    let here = folder.to_str().unwrap();
    let options = sequelizer_pg::ConnectOptions::new(here, "postgres", "postgres")
        .with_port(6000)
        .with_password("sqz")
        .with_tls(Tls::VerifyFull);
    let mut steps = Vec::new();
    sequelizer_pg::test(&options, &mut |checked| steps.push(checked))
        .await
        .unwrap();
    assert_eq!(steps.first().map(|c| c.step), Some(Step::Tcp));
    assert_eq!(
        steps.first().map(|c| &*c.detail),
        Some(&*path.to_string_lossy())
    );

    // What runs is stopped by the same way in.
    let mut server = Server::connect(&options).await.unwrap();
    let cancel = server.canceller();
    let (ran, ()) = tokio::join!(server.run("SELECT pg_sleep(30)", 1), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel().await.unwrap();
    });
    assert!(ran.unwrap_err().to_string().contains("cancel"));

    let gone = Server::connect(&options.with_port(6001)).await.unwrap_err();
    assert_eq!(gone.connect_problem(), ConnectProblem::Unreachable);
    serving.abort();
    std::fs::remove_dir_all(&folder).unwrap();

    let on_bastion = format!("/run/pg{}", setup::port() - 5500);
    let (way, trusted) = (Way::Bastion(bastion::route()), bastion::trusted());
    let options = sequelizer_pg::ConnectOptions::new(&on_bastion, "postgres", "postgres")
        .with_password("sqz")
        .with_way(&way)
        .with_trusted_hosts(&trusted);
    let mut server = Server::connect(&options).await.unwrap();
    assert!(matches!(
        server.run("SELECT 1", 10).await.unwrap(),
        Outcome::Rows(_)
    ));
}

#[tokio::test]
async fn a_key_the_bastion_does_not_know_is_refused() {
    let dir = std::env::temp_dir().join(format!("sequelizer-ssh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("other");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    let way = Way::Bastion(bastion::route().with_key(sequelizer_engine::SshKey::File(
        key.to_str().unwrap().into(),
    )));
    let trusted = bastion::trusted();
    let options =
        sequelizer_pg::ConnectOptions::new(bastion::database_host(), "postgres", "postgres")
            .with_tls(Tls::Off)
            .with_way(&way)
            .with_trusted_hosts(&trusted);
    let error = Server::connect(&options).await.unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        error.connect_problem(),
        ConnectProblem::SshRefused,
        "{error}"
    );
}

#[tokio::test]
async fn extensions_are_listed_with_their_versions() {
    use sequelizer_engine::ObjectKind;

    // Every database has this one, unless somebody dropped it.
    let listing = server().await.objects().await.unwrap();
    let language = listing
        .in_database(ObjectKind::Extension)
        .iter()
        .find(|x| &*x.name == "plpgsql")
        .unwrap();
    assert_eq!(language.detail.as_deref(), Some("1.0"));
}

/// The names of a kind that an extension brought, or that people made.
fn whose(listing: &Listing, schema: u32, kind: ObjectKind, brought: bool) -> Vec<&str> {
    let all = listing.of(schema, kind).iter();
    let whose = all.filter(|o| o.extension.is_some() == brought);
    whose.map(|o| &*o.name).collect()
}

/// `pg_trgm`'s functions and types are told from the person's own.
fn says_what_an_extension_brought(listing: &Listing, schema: u32) {
    let brought = |kind| whose(listing, schema, kind, true);
    assert!(brought(ObjectKind::Function).contains(&"similarity(text, text)"));
    assert!(brought(ObjectKind::Type).contains(&"gtrgm"));
    let theirs = listing.get("sqz_obj", "similarity(text, text)", ObjectKind::Function);
    let extension = theirs.and_then(|o| o.extension.as_deref());
    assert_eq!(extension, Some("pg_trgm"));
}

#[tokio::test]
async fn lists_every_kind_with_estimates_and_whose_it_is() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_obj CASCADE;
         DROP SCHEMA IF EXISTS sqz_obj_empty CASCADE;
         CREATE SCHEMA sqz_obj;
         CREATE SCHEMA sqz_obj_empty;
         CREATE TABLE sqz_obj.orders (id bigint PRIMARY KEY, status text);
         INSERT INTO sqz_obj.orders SELECT g, 'new' FROM generate_series(1, 500) g;
         ANALYZE sqz_obj.orders;
         CREATE TABLE sqz_obj.events (at date NOT NULL) PARTITION BY RANGE (at);
         CREATE TABLE sqz_obj.events_2025 PARTITION OF sqz_obj.events
             FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
         CREATE TABLE sqz_obj.events_2026 PARTITION OF sqz_obj.events
             FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
         INSERT INTO sqz_obj.events SELECT DATE '2025-06-01' + (g % 400) FROM generate_series(1, 300) g;
         ANALYZE sqz_obj.events;
         CREATE VIEW sqz_obj.order_summary AS SELECT status, count(*) FROM sqz_obj.orders GROUP BY status;
         CREATE MATERIALIZED VIEW sqz_obj.daily AS SELECT 1 AS one;
         CREATE SEQUENCE sqz_obj.ticket_seq;
         CREATE FUNCTION sqz_obj.order_total(bigint) RETURNS integer LANGUAGE sql AS 'SELECT 1';
         CREATE PROCEDURE sqz_obj.tidy(days int) LANGUAGE sql AS 'SELECT 1';
         CREATE AGGREGATE sqz_obj.total_of(int) (SFUNC = int4pl, STYPE = int);
         CREATE TYPE sqz_obj.order_status AS ENUM ('new', 'paid');
         CREATE DOMAIN sqz_obj.cents AS bigint CHECK (VALUE >= 0);
         CREATE TYPE sqz_obj.money_pair AS (amount bigint, currency text);
         CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA sqz_obj;
         CREATE FUNCTION sqz_obj.stamp() RETURNS event_trigger LANGUAGE plpgsql AS 'BEGIN END';
         -- Only on a command no test runs, so it never races other tests' DDL.
         CREATE EVENT TRIGGER sqz_stamp ON ddl_command_end WHEN TAG IN ('CREATE COLLATION') EXECUTE FUNCTION sqz_obj.stamp();
         CREATE EVENT TRIGGER sqz_off ON sql_drop EXECUTE FUNCTION sqz_obj.stamp();
         ALTER EVENT TRIGGER sqz_off DISABLE;",
    )
    .await
    .unwrap();

    let server = server().await;
    let listing = server.objects().await.unwrap();
    db.batch_execute(
        "DROP SCHEMA sqz_obj CASCADE;
         DROP SCHEMA sqz_obj_empty CASCADE;",
    )
    .await
    .unwrap();

    let schema = listing.schema("sqz_obj").unwrap();
    let names = |kind| whose(&listing, schema, kind, false);
    // The partitions are inside their table, not beside it; the sequence
    // behind the primary key is not there (bigint, not serial).
    assert_eq!(names(ObjectKind::Table), ["events", "orders"]);
    let triggers: Vec<(&str, Option<&str>)> = listing
        .in_database(ObjectKind::EventTrigger)
        .iter()
        .filter(|t| t.name.starts_with("sqz_"))
        .map(|t| (&*t.name, t.detail.as_deref()))
        .collect();
    assert_eq!(
        triggers,
        [
            ("sqz_off", Some("sql_drop, off")),
            ("sqz_stamp", Some("ddl_command_end"))
        ]
    );
    assert_eq!(names(ObjectKind::View), ["order_summary"]);
    assert_eq!(names(ObjectKind::MaterializedView), ["daily"]);
    assert_eq!(names(ObjectKind::Sequence), ["ticket_seq"]);
    says_what_an_extension_brought(&listing, schema);
    assert_eq!(
        names(ObjectKind::Function),
        ["order_total(bigint)", "stamp()", "tidy(IN days integer)"]
    );
    assert_eq!(names(ObjectKind::Aggregate), ["total_of(integer)"]);
    assert_eq!(
        names(ObjectKind::Type),
        ["cents", "money_pair", "order_status"]
    );

    let orders = listing.get("sqz_obj", "orders", ObjectKind::Table).unwrap();
    assert_eq!(orders.rows, Some(500));
    assert!(orders.bytes.is_some_and(|b| b > 0));
    assert_eq!(orders.care, None);
    let events = listing.get("sqz_obj", "events", ObjectKind::Table).unwrap();
    assert_eq!(events.rows, Some(300), "the partitions' rows, added up");
    let view = listing
        .get("sqz_obj", "order_summary", ObjectKind::View)
        .unwrap();
    assert_eq!((view.rows, view.bytes), (None, None), "a view has no size");
    let total = listing
        .get("sqz_obj", "order_total(bigint)", ObjectKind::Function)
        .unwrap();
    assert_eq!(total.detail.as_deref(), Some("integer"));
    let tidy = listing
        .get("sqz_obj", "tidy(IN days integer)", ObjectKind::Function)
        .unwrap();
    assert_eq!(tidy.detail.as_deref(), Some("procedure"));
    let status = listing
        .get("sqz_obj", "order_status", ObjectKind::Type)
        .unwrap();
    assert_eq!(status.detail.as_deref(), Some("enum"));

    let empty = listing.schema("sqz_obj_empty").unwrap();
    let empty_schema = listing.schema_at(empty).unwrap();
    assert!(empty_schema.can_create);
    assert_eq!(&*empty_schema.owner, "postgres");
    assert_eq!(listing.of(empty, ObjectKind::Table).len(), 0);
    assert!(listing.schema("pg_catalog").is_none());
    assert!(listing.schema("information_schema").is_none());
}

/// What a database sends, takes and reaches elsewhere is listed too, for a
/// login with no rights over it.
#[tokio::test]
async fn publications_subscriptions_and_foreign_servers_are_listed() {
    use sequelizer_engine::ObjectKind;

    let db = admin().await;
    db.batch_execute(
        "DROP PUBLICATION IF EXISTS sqz_pub_one; DROP PUBLICATION IF EXISTS sqz_pub_all;
         DROP SUBSCRIPTION IF EXISTS sqz_sub;
         DROP SERVER IF EXISTS sqz_far CASCADE; DROP FOREIGN DATA WRAPPER IF EXISTS sqz_wrap;
         DROP TABLE IF EXISTS sqz_sent; DROP ROLE IF EXISTS sqz_lists_ro;
         CREATE ROLE sqz_lists_ro LOGIN PASSWORD 'sqz';
         CREATE TABLE sqz_sent (id int PRIMARY KEY);
         -- Only inserts: a table without a key could take no UPDATE meanwhile.
         CREATE PUBLICATION sqz_pub_one FOR TABLE sqz_sent WITH (publish = 'insert');
         CREATE PUBLICATION sqz_pub_all FOR ALL TABLES WITH (publish = 'insert');
         CREATE FOREIGN DATA WRAPPER sqz_wrap;
         CREATE SERVER sqz_far FOREIGN DATA WRAPPER sqz_wrap",
    )
    .await
    .unwrap();
    // Not in a transaction with the rest; it connects to nothing.
    db.batch_execute(
        "CREATE SUBSCRIPTION sqz_sub CONNECTION 'host=nowhere' PUBLICATION p
         WITH (connect = false, enabled = false, slot_name = NONE, create_slot = false)",
    )
    .await
    .unwrap();
    let options = sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_lists_ro", "postgres")
        .with_port(setup::port())
        .with_password("sqz")
        .with_tls(Tls::Off);
    let listing = Server::connect(&options).await.unwrap().objects().await;
    db.batch_execute("DROP SUBSCRIPTION sqz_sub").await.unwrap();
    db.batch_execute(
        "DROP PUBLICATION sqz_pub_one; DROP PUBLICATION sqz_pub_all;
         DROP SERVER sqz_far; DROP FOREIGN DATA WRAPPER sqz_wrap;
         DROP TABLE sqz_sent; DROP ROLE sqz_lists_ro",
    )
    .await
    .unwrap();
    let listing = listing.unwrap();
    let said = |kind| -> Vec<(&str, Option<&str>)> {
        let all = listing.in_database(kind).iter();
        let ours = all.filter(|o| o.name.starts_with("sqz_"));
        ours.map(|o| (&*o.name, o.detail.as_deref())).collect()
    };
    assert_eq!(
        said(ObjectKind::Publication),
        [
            ("sqz_pub_all", Some("all tables")),
            ("sqz_pub_one", Some("1 table"))
        ]
    );
    assert_eq!(said(ObjectKind::Subscription), [("sqz_sub", Some("off"))]);
    assert_eq!(
        said(ObjectKind::ForeignServer),
        [("sqz_far", Some("sqz_wrap"))]
    );
}

#[tokio::test]
async fn lists_the_databases_this_login_may_connect_to() {
    let databases = server().await.databases().await.unwrap();
    assert!(databases.iter().any(|d| &**d == "postgres"));
    assert!(!databases.iter().any(|d| d.starts_with("template")));
}

/// Explorer starts in the schema whose tables are read the most: each says
/// how often its busiest was, partitions together, and only of tables the
/// login may open.
#[tokio::test]
async fn a_schema_says_how_busy_its_busiest_table_is() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_busy CASCADE; DROP SCHEMA IF EXISTS sqz_idle CASCADE;
         DROP ROLE IF EXISTS sqz_busy_ro;
         CREATE SCHEMA sqz_busy; CREATE SCHEMA sqz_idle;
         CREATE TABLE sqz_idle.t (id int);
         CREATE TABLE sqz_busy.days (day int) PARTITION BY LIST (day);
         CREATE TABLE sqz_busy.day_1 PARTITION OF sqz_busy.days FOR VALUES IN (1);
         CREATE TABLE sqz_busy.day_2 PARTITION OF sqz_busy.days FOR VALUES IN (2);
         CREATE ROLE sqz_busy_ro LOGIN PASSWORD 'sqz';
         GRANT USAGE ON SCHEMA sqz_busy, sqz_idle TO sqz_busy_ro;
         GRANT SELECT ON sqz_idle.t TO sqz_busy_ro",
    )
    .await
    .unwrap();
    for _ in 0..3 {
        db.batch_execute("SELECT * FROM sqz_busy.days")
            .await
            .unwrap();
    }
    let server = server().await;
    let busiest = |listing: &Listing, name: &str| {
        let schema = listing.schema(name).unwrap();
        listing.schema_at(schema).unwrap().busiest
    };
    // The server counts reads a moment after they are made.
    let started = std::time::Instant::now();
    loop {
        let listing = server.objects().await.unwrap();
        assert_eq!(busiest(&listing, "sqz_idle"), Some(0));
        if busiest(&listing, "sqz_busy") == Some(6) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "three reads of two partitions, not {:?}",
            busiest(&listing, "sqz_busy")
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        // A session left idle reports what it read only after ten seconds.
        db.batch_execute("SELECT 1").await.unwrap();
    }
    let options = sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_busy_ro", "postgres")
        .with_port(setup::port())
        .with_password("sqz")
        .with_tls(Tls::Off);
    let limited = Server::connect(&options).await.unwrap();
    let listing = limited.objects().await.unwrap();
    assert_eq!(busiest(&listing, "sqz_busy"), None, "it may open none");
    assert_eq!(busiest(&listing, "sqz_idle"), Some(0));
    drop(limited);
    db.batch_execute(
        "DROP SCHEMA sqz_busy CASCADE; DROP SCHEMA sqz_idle CASCADE; DROP ROLE sqz_busy_ro",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn what_opening_runs_reads_odd_names_and_function_definitions() {
    let db = admin().await;
    db.batch_execute(
        r#"DROP SCHEMA IF EXISTS "sqz_Open" CASCADE;
         CREATE SCHEMA "sqz_Open";
         CREATE TABLE "sqz_Open"."we""ird" (id int);
         INSERT INTO "sqz_Open"."we""ird" VALUES (1), (2);
         CREATE PROCEDURE "sqz_Open".tidy(days int) LANGUAGE sql AS 'SELECT 1';"#,
    )
    .await
    .unwrap();
    let mut server = server().await;
    let listing = server.objects().await.unwrap();
    let schema = listing.schema("sqz_Open").unwrap();
    let mut opened = Vec::new();
    for object in listing.objects().iter().filter(|o| o.schema == schema) {
        let sql = sequelizer_pg::open_sql("sqz_Open", &object.name, object.kind).unwrap();
        let Outcome::Rows(rows) = server.run(&sql, 10).await.unwrap() else {
            panic!("{sql} returned no rows");
        };
        opened.push((object.kind, rows.first.rows()));
        server.close_rows().await.unwrap();
    }
    db.batch_execute(r#"DROP SCHEMA "sqz_Open" CASCADE;"#)
        .await
        .unwrap();
    assert_eq!(
        opened,
        [(ObjectKind::Table, 2), (ObjectKind::Function, 1)],
        "the table's two rows, the procedure's one definition"
    );
}

#[tokio::test]
async fn peeking_reads_a_views_columns_in_order_and_skips_dropped_ones() {
    let db = admin().await;
    db.batch_execute(
        r#"DROP SCHEMA IF EXISTS sqz_peek CASCADE;
         CREATE SCHEMA sqz_peek;
         CREATE TABLE sqz_peek.t (id int, gone text, total numeric(10,2));
         ALTER TABLE sqz_peek.t DROP COLUMN gone;
         COMMENT ON COLUMN sqz_peek.t.total IS 'In cents';
         CREATE VIEW sqz_peek."Totals" AS SELECT id, total, now() AS at FROM sqz_peek.t;
         CREATE MATERIALIZED VIEW sqz_peek.m AS SELECT id FROM sqz_peek.t;"#,
    )
    .await
    .unwrap();
    let server = server().await;
    let names = |columns: &[sequelizer_context::Column]| {
        columns
            .iter()
            .map(|c| (c.name.to_string(), c.type_name.to_string()))
            .collect::<Vec<_>>()
    };
    let table = server.columns("sqz_peek", "t").await.unwrap();
    let view = server.columns("sqz_peek", "Totals").await.unwrap();
    let matview = server.columns("sqz_peek", "m").await.unwrap();
    let missing = server.columns("sqz_peek", "nothing").await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_peek CASCADE;")
        .await
        .unwrap();
    assert_eq!(
        names(&table),
        [
            ("id".into(), "integer".into()),
            ("total".into(), "numeric(10,2)".into())
        ]
    );
    assert_eq!(
        table.get(1).and_then(|c| c.comment.as_deref()),
        Some("In cents")
    );
    assert_eq!(
        names(&view),
        [
            ("id".into(), "integer".into()),
            ("total".into(), "numeric(10,2)".into()),
            ("at".into(), "timestamp with time zone".into())
        ]
    );
    assert_eq!(names(&matview), [("id".into(), "integer".into())]);
    assert_eq!(missing, []);
}

#[tokio::test]
async fn signing_in_over_tls_binds_the_channel() {
    // Required, so this fails unless the server took SCRAM-SHA-256-PLUS
    // with the certificate hash Sequelizer sent.
    let server = Server::connect(
        &options()
            .with_tls(Tls::Require)
            .with_channel_binding_required(),
    )
    .await
    .unwrap();
    assert!(server.version().major >= 14);
    // Without TLS there is no channel to bind: refused, not signed in
    // without it.
    let refused =
        Server::connect(&options().with_tls(Tls::Off).with_channel_binding_required()).await;
    assert!(refused.is_err());
}

/// The test servers' CA (`scripts/test-servers.sh` writes it).
#[cfg(test)]
fn test_ca() -> sequelizer_pg::TlsFiles {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/test-tls/ca.crt");
    let pem = std::fs::read(path).unwrap_or_else(|error| {
        panic!("run scripts/test-servers.sh: it writes the test CA ({error})")
    });
    sequelizer_pg::TlsFiles {
        ca: Some(pem.into()),
        client: None,
    }
}

#[tokio::test]
async fn a_chosen_ca_file_verifies_the_server() {
    let files = test_ca();
    let server = Server::connect(&options().with_tls(Tls::VerifyFull).with_tls_files(&files))
        .await
        .unwrap();
    assert!(server.version().major >= 14);
    // Cancelling goes the same way, trusting the same file.
    server.canceller().cancel().await.unwrap();
    // Without it the system's roots don't know the test CA: refused.
    let refused = Server::connect(&options().with_tls(Tls::VerifyFull)).await;
    assert!(refused.is_err());
    // A file that isn't a certificate says so before anything is sent.
    let junk = sequelizer_pg::TlsFiles {
        ca: Some(b"not a certificate".as_slice().into()),
        client: None,
    };
    let refused = Server::connect(&options().with_tls(Tls::VerifyFull).with_tls_files(&junk)).await;
    assert!(refused.is_err_and(|error| error.to_string().contains("CA file")));
}

#[tokio::test]
async fn a_tables_details_come_back_in_one_go() {
    let db = admin().await;
    db.batch_execute(DETAILS_SETUP).await.unwrap();
    let server = server().await;
    let table = server.table("sqz_tv", "orders").await.unwrap().unwrap();
    let details = &table.details;

    let about = &details.about;
    assert_eq!(&*about.owner, "postgres");
    assert_eq!(about.comment.as_deref(), Some("One row per checkout"));
    assert_eq!(about.rows, Some(400));
    assert!(about.heap_bytes > 0 && about.index_bytes > 0, "{about:?}");
    assert!(details.row_security);

    details_columns(&table);
    details_keys(details, server.version().major);
    details_rest(details);
    details_uses(&table);
    details_activity(&server).await;
    assert_eq!(server.table("sqz_tv", "nothing").await.unwrap(), None);
    db.batch_execute(
        "DROP SCHEMA sqz_tv CASCADE; DROP ROLE sqz_tv_login; DROP ROLE sqz_tv_reader;",
    )
    .await
    .unwrap();
}

/// A generated column PostgreSQL 18 works out as it is read was taken for
/// one with a default, so it could be typed into and its DDL was wrong.
#[tokio::test]
async fn a_virtual_column_is_generated_too() {
    use sequelizer_engine::ColumnDefault;

    let server = server().await;
    if server.version().major < 18 {
        return;
    }
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS public.sqz_virtual;
         CREATE TABLE public.sqz_virtual (n int, twice int GENERATED ALWAYS AS (n * 2) VIRTUAL)",
    )
    .await
    .unwrap();
    let table = server
        .table("public", "sqz_virtual")
        .await
        .unwrap()
        .unwrap();
    let twice = table.details.columns.get(1).unwrap();
    assert_eq!(
        twice.default,
        Some(ColumnDefault::Generated {
            expression: "(n * 2)".into(),
            stored: false,
        })
    );
    assert!(!twice.editable());
    db.batch_execute("DROP TABLE public.sqz_virtual")
        .await
        .unwrap();
}

/// The table view tests' setup and checks.
#[cfg(test)]
mod table_checks {
    pub const DETAILS_SETUP: &str = "DROP SCHEMA IF EXISTS sqz_tv CASCADE;
         DROP ROLE IF EXISTS sqz_tv_login; DROP ROLE IF EXISTS sqz_tv_reader;
         CREATE ROLE sqz_tv_reader NOLOGIN;
         CREATE ROLE sqz_tv_login LOGIN IN ROLE sqz_tv_reader;
         CREATE SCHEMA sqz_tv;
         CREATE TABLE sqz_tv.customers (id bigint PRIMARY KEY);
         CREATE TABLE sqz_tv.orders (
             id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
             customer_id bigint NOT NULL REFERENCES sqz_tv.customers (id),
             status text NOT NULL DEFAULT 'pending' COLLATE \"C\",
             total_cents bigint NOT NULL CHECK (total_cents >= 0),
             coupon text,
             doubled bigint GENERATED ALWAYS AS (total_cents * 2) STORED,
             parent_id bigint REFERENCES sqz_tv.orders (id));
         COMMENT ON TABLE sqz_tv.orders IS 'One row per checkout';
         COMMENT ON COLUMN sqz_tv.orders.total_cents IS 'Minor units';
         CREATE INDEX orders_status_idx ON sqz_tv.orders (status);
         CREATE TABLE sqz_tv.order_items (
             order_id bigint REFERENCES sqz_tv.orders (id), n int);
         INSERT INTO sqz_tv.customers SELECT g FROM generate_series(1, 10) g;
         INSERT INTO sqz_tv.orders (customer_id, status, total_cents, coupon)
             SELECT 1 + g % 10, CASE WHEN g % 2 = 0 THEN 'paid' ELSE 'pending' END, g,
                    CASE WHEN g % 4 = 0 THEN 'X' END
             FROM generate_series(1, 400) g;
         ANALYZE sqz_tv.orders;
         CREATE FUNCTION sqz_tv.touch() RETURNS trigger LANGUAGE plpgsql
             AS 'BEGIN RETURN NEW; END';
         CREATE TRIGGER orders_touch BEFORE UPDATE ON sqz_tv.orders
             FOR EACH ROW EXECUTE FUNCTION sqz_tv.touch();
         CREATE TRIGGER orders_audit AFTER UPDATE OF status ON sqz_tv.orders
             FOR EACH STATEMENT EXECUTE FUNCTION sqz_tv.touch();
         ALTER TABLE sqz_tv.orders DISABLE TRIGGER orders_audit;
         ALTER TABLE sqz_tv.orders ENABLE ROW LEVEL SECURITY;
         CREATE POLICY own_rows ON sqz_tv.orders FOR SELECT TO sqz_tv_reader
             USING (customer_id = 1);
         GRANT SELECT, INSERT ON sqz_tv.orders TO sqz_tv_reader;
         CREATE VIEW sqz_tv.paid AS SELECT id, total_cents FROM sqz_tv.orders
             WHERE status = 'paid';";

    pub fn details_columns(table: &sequelizer_pg::table::Table) {
        use sequelizer_engine::{ColumnDefault, Distinct};

        let details = &table.details;
        let names: Vec<&str> = details.columns.iter().map(|c| &*c.name).collect();
        assert_eq!(
            names,
            [
                "id",
                "customer_id",
                "status",
                "total_cents",
                "coupon",
                "doubled",
                "parent_id"
            ]
        );
        let column = |name: &str| details.columns.iter().find(|c| &*c.name == name).unwrap();
        assert_eq!(
            column("id").default,
            Some(ColumnDefault::Identity { always: true })
        );
        assert_eq!(
            column("status").default,
            Some(ColumnDefault::Expression("'pending'::text".into()))
        );
        assert_eq!(
            column("doubled").default,
            Some(ColumnDefault::Generated {
                expression: "(total_cents * 2)".into(),
                stored: true,
            })
        );
        assert!(!column("status").nullable && column("coupon").nullable);
        assert_eq!(
            column("total_cents").comment.as_deref(),
            Some("Minor units")
        );
        assert_eq!(column("status").distinct, Some(Distinct::Count(2.)));
        assert_eq!(column("id").distinct, Some(Distinct::Share(1.)));
        let nulls = column("coupon").null_fraction.unwrap();
        assert!((0.7..0.8).contains(&nulls), "{nulls}");
        // Only `status` was given a collation of its own.
        assert_eq!(
            table.shapes.collations.iter().flatten().collect::<Vec<_>>(),
            [&Box::<str>::from("C")]
        );
    }

    pub fn details_keys(details: &sequelizer_engine::TableDetails, major: u16) {
        use sequelizer_engine::{ConstraintKind, IndexKind};

        let kinds: Vec<_> = details
            .constraints
            .iter()
            .map(|c| (c.kind, &*c.definition))
            .collect();
        assert_eq!(
            kinds.first(),
            Some(&(ConstraintKind::PrimaryKey, "PRIMARY KEY (id)"))
        );
        assert!(kinds.contains(&(ConstraintKind::Check, "CHECK (total_cents >= 0)")));
        assert_eq!(
            kinds
                .iter()
                .filter(|(k, _)| *k == ConstraintKind::ForeignKey)
                .count(),
            2
        );

        let indexes: Vec<_> = details
            .indexes
            .iter()
            .map(|i| (&*i.name, &*i.definition, i.kind, i.constraint))
            .collect();
        assert_eq!(
            indexes,
            [
                ("orders_pkey", "btree (id)", IndexKind::Primary, true),
                (
                    "orders_status_idx",
                    "btree (status)",
                    IndexKind::Plain,
                    false
                )
            ]
        );
        assert_eq!(
            details.indexes.iter().all(|i| i.last_used.is_none()),
            major < 16 || details.indexes.iter().all(|i| i.scans == Some(0)),
        );

        // Out: customers and itself. In: order_items (not indexed) and itself.
        let out: Vec<_> = details
            .points_to
            .iter()
            .map(|r| (&*r.table, r.columns.join(","), r.other_columns.join(",")))
            .collect();
        assert_eq!(
            out,
            [
                ("sqz_tv.customers", "customer_id".into(), "id".into()),
                ("sqz_tv.orders", "parent_id".into(), "id".into())
            ]
        );
        let incoming: Vec<_> = details
            .pointed_from
            .iter()
            .map(|r| {
                (
                    &*r.table,
                    r.columns.join(","),
                    r.other_columns.join(","),
                    r.indexed,
                )
            })
            .collect();
        assert_eq!(
            incoming,
            [
                ("sqz_tv.order_items", "id".into(), "order_id".into(), false),
                ("sqz_tv.orders", "id".into(), "parent_id".into(), false)
            ]
        );
        assert_eq!(details.counts().relations, 4);
    }

    pub fn details_rest(details: &sequelizer_engine::TableDetails) {
        use sequelizer_engine::{Privileges, TriggerState};

        let triggers: Vec<_> = details
            .triggers
            .iter()
            .map(|t| (&*t.name, &*t.when, &*t.calls, t.state))
            .collect();
        assert_eq!(
            triggers,
            [
                (
                    "orders_audit",
                    "AFTER UPDATE OF status, each statement",
                    "sqz_tv.touch()",
                    TriggerState::Disabled
                ),
                (
                    "orders_touch",
                    "BEFORE UPDATE, each row",
                    "sqz_tv.touch()",
                    TriggerState::Enabled
                )
            ]
        );
        assert!(
            details.triggers[1]
                .statement
                .starts_with("CREATE TRIGGER orders_touch")
        );

        let policy = details.policies.first().unwrap();
        assert_eq!(
            (&*policy.name, &*policy.command, policy.permissive),
            ("own_rows", "SELECT", true)
        );
        assert_eq!(policy.roles, [Box::<str>::from("sqz_tv_reader")]);
        assert_eq!(policy.using.as_deref(), Some("(customer_id = 1)"));

        let reader = details
            .grants
            .iter()
            .find(|g| &*g.role == "sqz_tv_reader")
            .unwrap();
        assert!(
            reader
                .privileges
                .has(Privileges::SELECT.with(Privileges::INSERT))
        );
        assert!(!reader.privileges.has(Privileges::UPDATE));
        assert_eq!(reader.logins, [Box::<str>::from("sqz_tv_login")]);
        let owner = details.grants.last().unwrap();
        assert!(owner.owner && owner.privileges.has(Privileges::TRUNCATE));
    }

    /// The key Data pages by, what the table uses and what uses it.
    pub fn details_uses(table: &sequelizer_pg::table::Table) {
        let key = table.key.as_ref().unwrap();
        let key: Vec<(&str, &str)> = key
            .columns
            .iter()
            .map(|c| (&*c.name, &*c.type_name))
            .collect();
        assert_eq!(key, [("id", "bigint")]);
        let uses: Vec<(&str, &str, &str)> = table
            .details
            .depends_on
            .iter()
            .map(|d| (&*d.kind, &*d.name, &*d.via))
            .collect();
        assert_eq!(
            uses,
            [
                (
                    "function",
                    "sqz_tv.touch()",
                    "trigger orders_audit, trigger orders_touch"
                ),
                (
                    "table",
                    "sqz_tv.customers",
                    "constraint orders_customer_id_fkey"
                ),
            ]
        );
        let dependants: Vec<(&str, &str, &str)> = table
            .details
            .used_by
            .iter()
            .map(|d| (&*d.kind, &*d.name, &*d.via))
            .collect();
        assert_eq!(
            dependants,
            [(
                "view",
                "sqz_tv.paid",
                "column id, column status, column total_cents"
            )]
        );
    }

    /// Activity statistics arrive a moment after the work that makes them:
    /// asked again for up to five seconds, until ANALYZE shows.
    pub async fn details_activity(server: &sequelizer_pg::Server) {
        let mut seen = None;
        for _ in 0..50 {
            let table = server.table("sqz_tv", "orders").await.unwrap().unwrap();
            let about = table.details.about;
            seen = Some(about.clone());
            if let Some(analyzed) = about.analyzed {
                assert!(!analyzed.automatic, "ANALYZE was run by hand");
                // The inserts' counts are flushed when the setup's session
                // has been idle a while: read, whatever they say yet.
                assert!(about.live_rows.is_some() && about.dead_rows.is_some());
                assert_eq!(about.tablespace, None, "the database's default");
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the table's activity never showed its ANALYZE: {seen:?}");
    }

    pub const DDL_SETUP: &str = "DROP SCHEMA IF EXISTS sqz_ddl CASCADE;
         DROP ROLE IF EXISTS sqz_ddl_reader;
         CREATE ROLE sqz_ddl_reader NOLOGIN;
         CREATE SCHEMA sqz_ddl;
         CREATE TABLE sqz_ddl.customers (id bigint PRIMARY KEY);
         CREATE FUNCTION sqz_ddl.touch() RETURNS trigger LANGUAGE plpgsql
             AS 'BEGIN RETURN NEW; END';
         CREATE TABLE sqz_ddl.\"Order\" (
             id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
             customer_id bigint NOT NULL REFERENCES sqz_ddl.customers (id),
             \"user\" text NOT NULL DEFAULT 'it''s' COLLATE \"C\",
             total_cents bigint NOT NULL CHECK (total_cents >= 0),
             doubled bigint GENERATED ALWAYS AS (total_cents * 2) STORED,
             meta jsonb NOT NULL DEFAULT '{}'::jsonb,
             parent_id bigint REFERENCES sqz_ddl.\"Order\" (id),
             UNIQUE (customer_id, total_cents)) WITH (fillfactor = 90);
         COMMENT ON TABLE sqz_ddl.\"Order\" IS 'One row per checkout.\nTwo lines.';
         COMMENT ON COLUMN sqz_ddl.\"Order\".\"user\" IS 'Who''s';
         CREATE INDEX order_meta ON sqz_ddl.\"Order\" USING gin (meta jsonb_path_ops);
         CREATE INDEX order_open ON sqz_ddl.\"Order\" (total_cents DESC) WHERE \"user\" <> 'x';
         CREATE TRIGGER touch BEFORE UPDATE ON sqz_ddl.\"Order\"
             FOR EACH ROW EXECUTE FUNCTION sqz_ddl.touch();
         CREATE TRIGGER audit AFTER INSERT OR UPDATE OF \"user\" ON sqz_ddl.\"Order\"
             FOR EACH STATEMENT EXECUTE FUNCTION sqz_ddl.touch();
         ALTER TABLE sqz_ddl.\"Order\" DISABLE TRIGGER audit;
         ALTER TABLE sqz_ddl.\"Order\" ENABLE ROW LEVEL SECURITY;
         CREATE POLICY mine ON sqz_ddl.\"Order\" AS RESTRICTIVE FOR UPDATE TO sqz_ddl_reader
             USING (customer_id = 1) WITH CHECK (total_cents < 100);
         CREATE POLICY everyone ON sqz_ddl.\"Order\" FOR SELECT USING (true);
         GRANT SELECT, UPDATE ON sqz_ddl.\"Order\" TO sqz_ddl_reader;";

    /// A table's details but what use and size record.
    pub fn without_use(
        table: &sequelizer_pg::table::Table,
    ) -> (
        sequelizer_engine::TableDetails,
        sequelizer_pg::table::Shapes,
    ) {
        let mut details = table.details.clone();
        details.about.rows = None;
        details.about.heap_bytes = 0;
        details.about.index_bytes = 0;
        details.about.toast_bytes = 0;
        details.about.stats_since = None;
        details.about.dead_rows = None;
        details.about.live_rows = None;
        details.about.vacuumed = None;
        details.about.analyzed = None;
        for index in &mut details.indexes {
            index.bytes = 0;
            index.scans = None;
            index.last_used = None;
        }
        for column in &mut details.columns {
            column.null_fraction = None;
            column.distinct = None;
        }
        (details, table.shapes.clone())
    }
}

use table_checks::{
    DDL_SETUP, DETAILS_SETUP, details_activity, details_columns, details_keys, details_rest,
    details_uses, without_use,
};

/// The DDL tab's script makes the same table again: read it, drop the
/// table, run the script, and read it again.
#[tokio::test]
async fn a_tables_ddl_makes_the_same_table_again() {
    use sequelizer_engine::{DdlOptions, DdlSection};
    use sequelizer_pg::ddl::table_ddl;

    let db = admin().await;
    db.batch_execute(DDL_SETUP).await.unwrap();
    let server = server().await;
    let before = server.table("sqz_ddl", "Order").await.unwrap().unwrap();
    let options = DdlOptions {
        grants: true,
        ..DdlOptions::default()
    };
    let script = table_ddl("sqz_ddl", "Order", &before, options);
    let sections: Vec<_> = script.sections.iter().map(|(s, _, n)| (*s, *n)).collect();
    assert_eq!(
        sections,
        [
            (DdlSection::Table, 7),
            (DdlSection::Constraints, 5),
            (DdlSection::Indexes, 2),
            (DdlSection::Triggers, 2),
            (DdlSection::Policies, 3),
            (DdlSection::Comments, 2),
            (DdlSection::Grants, 2),
        ],
        "{}",
        script.text
    );
    // Each section's lines are its own, and they follow on.
    let lines: Vec<&str> = script.text.lines().collect();
    for (section, range, _) in &script.sections {
        let first = lines[range.start];
        let expected = match section {
            DdlSection::Table => "-- Table: sqz_ddl.\"Order\"",
            DdlSection::Constraints => "ALTER TABLE sqz_ddl.\"Order\" ADD CONSTRAINT",
            DdlSection::Indexes | DdlSection::Triggers => "CREATE",
            DdlSection::Policies => "ALTER TABLE sqz_ddl.\"Order\" ENABLE ROW LEVEL",
            DdlSection::Comments => "COMMENT ON TABLE",
            DdlSection::Grants => "ALTER TABLE sqz_ddl.\"Order\" OWNER TO postgres;",
            DdlSection::Partitions => unreachable!("it isn't split"),
        };
        assert!(first.starts_with(expected), "{section:?}: {first}");
    }
    assert!(
        script.text.contains(
            "\n    \"user\"       text    COLLATE \"C\" NOT NULL DEFAULT 'it''s'::text,\n"
        ),
        "{}",
        script.text
    );

    db.batch_execute("DROP TABLE sqz_ddl.\"Order\"")
        .await
        .unwrap();
    db.batch_execute(&script.text)
        .await
        .unwrap_or_else(|error| panic!("{error:?}\n{}", script.text));
    let after = server.table("sqz_ddl", "Order").await.unwrap().unwrap();

    assert_eq!(without_use(&after), without_use(&before), "{}", script.text);
    assert_eq!(table_ddl("sqz_ddl", "Order", &after, options), script);
    db.batch_execute("DROP SCHEMA sqz_ddl CASCADE; DROP ROLE sqz_ddl_reader;")
        .await
        .unwrap();
}

/// A partitioned table says what it is split into, each partition whose it
/// is, and their scripts put them all back.
#[tokio::test]
async fn a_table_says_its_partitions_and_makes_them_again() {
    use sequelizer_engine::DdlOptions;
    use sequelizer_pg::ddl::table_ddl;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_split CASCADE; CREATE SCHEMA sqz_split;
         CREATE TABLE sqz_split.views (id int, at date NOT NULL, place text, PRIMARY KEY (id, at, place))
             PARTITION BY RANGE (at);
         CREATE INDEX views_place ON sqz_split.views (place);
         CREATE TABLE sqz_split.\"Views 25\" PARTITION OF sqz_split.views
             FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
         CREATE TABLE sqz_split.views_26 PARTITION OF sqz_split.views
             FOR VALUES FROM ('2026-01-01') TO ('2027-01-01') PARTITION BY LIST (place);
         CREATE TABLE sqz_split.views_26_in PARTITION OF sqz_split.views_26 FOR VALUES IN ('in');
         CREATE TABLE sqz_split.views_26_uk PARTITION OF sqz_split.views_26 FOR VALUES IN ('uk');
         CREATE TABLE sqz_split.views_rest PARTITION OF sqz_split.views DEFAULT;
         CREATE TABLE sqz_split.empty (id int) PARTITION BY HASH (id);
         INSERT INTO sqz_split.views SELECT g, '2026-05-01', CASE WHEN g % 2 = 0 THEN 'in' ELSE 'uk' END
             FROM generate_series(1, 200) g;
         ANALYZE sqz_split.views;",
    )
    .await
    .unwrap();
    let server = server().await;
    let table = async |name: &str| server.table("sqz_split", name).await.unwrap().unwrap();

    let whole = table("views").await;
    let split = whole.details.partitions.as_ref().unwrap();
    assert_eq!(&*split.by, "RANGE (at)");
    let said: Vec<_> = split
        .parts
        .iter()
        .map(|p| (&*p.name, &*p.holds, p.by.as_deref(), p.rows))
        .collect();
    assert_eq!(
        said,
        [
            (
                "Views 25",
                "FROM ('2025-01-01') TO ('2026-01-01')",
                None,
                Some(0)
            ),
            (
                "views_26",
                "FROM ('2026-01-01') TO ('2027-01-01')",
                Some("LIST (place)"),
                Some(200)
            ),
            ("views_rest", "DEFAULT", None, Some(0)),
        ]
    );
    assert!(split.parts.iter().all(|p| p.bytes > 0));
    assert!(
        split
            .parts
            .iter()
            .all(|p| p.schema.as_deref() == Some("sqz_split"))
    );
    assert_eq!(whole.details.part_of, None);
    let empty = table("empty").await.details.partitions.unwrap();
    assert_eq!((&*empty.by, empty.parts.len()), ("HASH (id)", 0));

    let part = table("Views 25").await;
    let of = part.details.part_of.as_ref().unwrap();
    assert_eq!((&*of.schema, &*of.name), ("sqz_split", "views"));
    assert_eq!(part.details.partitions, None);

    let options = DdlOptions::default();
    let script = table_ddl("sqz_split", "views", &whole, options);
    let own = table_ddl("sqz_split", "Views 25", &part, options);
    db.batch_execute("DROP TABLE sqz_split.views")
        .await
        .unwrap();
    db.batch_execute(&script.text)
        .await
        .unwrap_or_else(|error| panic!("{error:?}\n{}", script.text));
    // One partition alone, made on its own and put in its place.
    db.batch_execute("DROP TABLE sqz_split.\"Views 25\"")
        .await
        .unwrap();
    db.batch_execute(&own.text)
        .await
        .unwrap_or_else(|error| panic!("{error:?}\n{}", own.text));
    let again = table("views").await;
    assert_eq!(table_ddl("sqz_split", "views", &again, options), script);
    assert!(again.details.indexes.iter().all(|index| index.valid));
    db.batch_execute("DROP SCHEMA sqz_split CASCADE")
        .await
        .unwrap();
}

/// Listing while someone else drops objects (a migration running, say)
/// lists what is still there rather than failing. A function dropped
/// after the listing's snapshot is still in its rows, but has no
/// arguments left to name: a transaction begun before the drop makes
/// that certain.
#[tokio::test]
async fn listing_survives_objects_dropped_while_it_reads() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_race CASCADE; CREATE SCHEMA sqz_race;
         CREATE FUNCTION sqz_race.gone(a int) RETURNS int LANGUAGE sql AS 'SELECT 1';
         CREATE FUNCTION sqz_race.kept(a int) RETURNS int LANGUAGE sql AS 'SELECT 1';
         CREATE FUNCTION sqz_race.gone_pl(a int) RETURNS int LANGUAGE plpgsql AS 'BEGIN RETURN 1; END';
         CREATE TABLE sqz_race.t (a int, b text);
         CREATE MATERIALIZED VIEW sqz_race.gone_mv AS SELECT a, b FROM sqz_race.t;
         CREATE VIEW sqz_race.gone_v AS SELECT a FROM sqz_race.t;
         CREATE STATISTICS sqz_race.gone_st (mcv) ON a, b FROM sqz_race.t;
         CREATE SEQUENCE sqz_race.gone_seq;
         CREATE TYPE sqz_race.gone_ty AS (x int);",
    )
    .await
    .unwrap();
    let mut server = server().await;
    server
        .run("BEGIN ISOLATION LEVEL REPEATABLE READ", 10)
        .await
        .unwrap();
    // The snapshot is taken here, with both functions in it.
    server.run("SELECT 1", 10).await.unwrap();
    db.batch_execute(
        "DROP FUNCTION sqz_race.gone(int); DROP FUNCTION sqz_race.gone_pl(int);
         DROP MATERIALIZED VIEW sqz_race.gone_mv; DROP VIEW sqz_race.gone_v;
         DROP STATISTICS sqz_race.gone_st; DROP SEQUENCE sqz_race.gone_seq;
         DROP TYPE sqz_race.gone_ty; DROP TABLE sqz_race.t;",
    )
    .await
    .unwrap();
    let listing = server.objects().await;
    let listing = listing.unwrap_or_else(|error| panic!("{error:?}"));
    server.run("ROLLBACK", 10).await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_race CASCADE;")
        .await
        .unwrap();
    let schema = listing.schema("sqz_race").unwrap();
    let names: Vec<&str> = listing
        .objects()
        .iter()
        .filter(|o| o.schema == schema)
        .map(|o| &*o.name)
        .collect();
    // What the snapshot holds is listed; the dropped functions, whose
    // arguments can no longer be named, are left out.
    assert!(names.contains(&"kept(a integer)"), "{names:?}");
    assert!(names.contains(&"gone_mv"), "{names:?}");
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with("gone(") || name.starts_with("gone_pl(")),
        "{names:?}"
    );
}

/// A query's rows read again to be exported: whole where the grid's were
/// cut, all of them, with the open result and the person's transaction as
/// they were, and nothing written.
#[tokio::test]
async fn rows_are_read_whole_and_leave_the_session_as_it_was() {
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS sqz_whole; CREATE TABLE sqz_whole (n int, doc text);
         INSERT INTO sqz_whole SELECT g, repeat('é', 10000) FROM generate_series(1, 700) g;
         DROP SEQUENCE IF EXISTS sqz_whole_seq; CREATE SEQUENCE sqz_whole_seq;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let sql = "SELECT n, doc FROM sqz_whole ORDER BY n -- all;";
    let read = async |server: &mut Server, sql: &str| {
        let (parts, mut heard) = tokio::sync::mpsc::channel(1);
        let listening = tokio::spawn(async move {
            let mut lengths = Vec::new();
            while let Some(part) = heard.recv().await {
                let part: sequelizer_pg::whole::WholeRows = part;
                lengths.extend(part.rows().map(|row| row[1].map(|doc| doc.chars().count())));
            }
            lengths
        });
        let total = server.read_whole(sql, &parts).await;
        drop(parts);
        (total, listening.await.unwrap())
    };

    // Outside any transaction.
    let (total, lengths) = read(&mut server, sql).await;
    assert_eq!(total.unwrap(), 700);
    assert_eq!(lengths, vec![Some(10_000); 700]);

    // With a result open, whose rows can still be paged after.
    assert!(matches!(
        server.run(sql, 10).await.unwrap(),
        Outcome::Rows(_)
    ));
    let (total, _) = read(&mut server, sql).await;
    assert_eq!(total.unwrap(), 700);
    assert_eq!(server.fetch(690, 10, 2).await.unwrap().rows(), 10);

    // In the person's transaction, which sees its own change, goes on and
    // may still write.
    server.run("BEGIN", 10).await.unwrap();
    server
        .run("INSERT INTO sqz_whole VALUES (701, 'mine')", 10)
        .await
        .unwrap();
    let (total, _) = read(&mut server, sql).await;
    assert_eq!(total.unwrap(), 701);
    // A query that would change something is refused, and ends nothing.
    let (refused, _) = read(&mut server, "SELECT 1, nextval('sqz_whole_seq')::text").await;
    assert!(refused.is_err());
    let (refused, _) = read(&mut server, "DELETE FROM sqz_whole").await;
    assert!(refused.is_err());
    server
        .run("INSERT INTO sqz_whole VALUES (702, 'mine')", 10)
        .await
        .unwrap();
    server.run("COMMIT", 10).await.unwrap();

    // Nobody listening: it stops early, and the session is usable.
    let (parts, heard) = tokio::sync::mpsc::channel::<sequelizer_pg::whole::WholeRows>(1);
    drop(heard);
    assert!(server.read_whole(sql, &parts).await.unwrap() < 702);
    let (total, _) = read(&mut server, sql).await;
    assert_eq!(total.unwrap(), 702);
    db.batch_execute("DROP TABLE sqz_whole; DROP SEQUENCE sqz_whole_seq;")
        .await
        .unwrap();
}

/// Functions coming and going with the types they take, all the while the
/// listing is read inside a person's transaction: it never fails, so the
/// transaction is never ended by it.
#[tokio::test]
async fn listing_never_ends_a_transaction_while_functions_come_and_go() {
    let db = admin().await;
    db.batch_execute("DROP SCHEMA IF EXISTS sqz_churn CASCADE; CREATE SCHEMA sqz_churn;")
        .await
        .unwrap();
    let churning = (0..6).map(|n| {
        tokio::spawn(async move {
            let db = admin().await;
            loop {
                db.batch_execute(&format!(
                    "CREATE TYPE sqz_churn.t{n} AS ENUM ('a');
                     CREATE FUNCTION sqz_churn.f{n}(x sqz_churn.t{n}) RETURNS int
                         LANGUAGE sql AS 'SELECT 1';"
                ))
                .await
                .unwrap();
                db.batch_execute(&format!("DROP TYPE sqz_churn.t{n} CASCADE;"))
                    .await
                    .unwrap();
            }
        })
    });
    let churning: Vec<_> = churning.collect();
    let mut server = server().await;
    server.run("BEGIN", 10).await.unwrap();
    for read in 0..150 {
        if let Err(error) = server.objects().await {
            panic!("read {read}: {error:?}");
        }
    }
    server.run("ROLLBACK", 10).await.unwrap();
    for churn in churning {
        churn.abort();
        // Stopped on purpose: how it ended says nothing.
        churn.await.ok();
    }
    db.batch_execute("DROP SCHEMA sqz_churn CASCADE;")
        .await
        .unwrap();
}

/// Published tables coming and going meanwhile don't end it either; and
/// how many are published is still counted, those of a whole schema too.
#[tokio::test]
async fn listing_never_ends_a_transaction_while_published_tables_come_and_go() {
    use sequelizer_engine::ObjectKind;

    let db = admin().await;
    let gone = "DROP PUBLICATION IF EXISTS churned; DROP PUBLICATION IF EXISTS churned_whole;
                DROP SCHEMA IF EXISTS sqz_published CASCADE;";
    db.batch_execute(gone).await.unwrap();
    db.batch_execute("CREATE SCHEMA sqz_published; CREATE PUBLICATION churned;")
        .await
        .unwrap();
    let churning = (0..4).map(|n| {
        tokio::spawn(async move {
            let db = admin().await;
            loop {
                db.batch_execute(&format!(
                    "CREATE TABLE sqz_published.t{n} (id int PRIMARY KEY);
                     ALTER PUBLICATION churned ADD TABLE sqz_published.t{n};"
                ))
                .await
                .unwrap();
                db.batch_execute(&format!("DROP TABLE sqz_published.t{n}"))
                    .await
                    .unwrap();
            }
        })
    });
    let churning: Vec<_> = churning.collect();
    let mut server = server().await;
    server.run("BEGIN", 10).await.unwrap();
    for read in 0..150 {
        if let Err(error) = server.objects().await {
            panic!("read {read}: {error:?}");
        }
    }
    server.run("ROLLBACK", 10).await.unwrap();
    for churn in churning {
        churn.abort();
        // Stopped on purpose: how it ended says nothing.
        churn.await.ok();
    }
    db.batch_execute(
        "CREATE TABLE sqz_published.a (id int PRIMARY KEY);
         CREATE TABLE sqz_published.b (id int PRIMARY KEY);",
    )
    .await
    .unwrap();
    let whole = server.version() >= Version::new(15, 0);
    if whole {
        db.batch_execute("CREATE PUBLICATION churned_whole FOR TABLES IN SCHEMA sqz_published")
            .await
            .unwrap();
    }
    let listing = server.objects().await.unwrap();
    db.batch_execute(gone).await.unwrap();
    let said = |name: &str| {
        let all = listing.in_database(ObjectKind::Publication);
        let found = all.iter().find(|o| &*o.name == name);
        found.and_then(|o| o.detail.as_deref())
    };
    // The last tables made may or may not have been dropped again.
    assert!(said("churned").is_some_and(|said| said.contains(" table")));
    let in_schema = said("churned_whole").and_then(|said| said.split(' ').next()?.parse().ok());
    assert_eq!(in_schema.is_some_and(|n: u32| n >= 2), whole);
}

/// A table read while its index, constraint and trigger are dropped
/// doesn't fail on what went, as the listing doesn't.
#[tokio::test]
async fn a_table_read_while_its_parts_are_dropped_shows_what_is_left() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_race_t CASCADE; CREATE SCHEMA sqz_race_t;
         CREATE FUNCTION sqz_race_t.f() RETURNS trigger LANGUAGE plpgsql
             AS 'BEGIN RETURN NEW; END';
         CREATE TABLE sqz_race_t.t (id int PRIMARY KEY, n int CONSTRAINT positive CHECK (n > 0));
         CREATE INDEX t_n ON sqz_race_t.t (n);
         CREATE TRIGGER t_f BEFORE UPDATE ON sqz_race_t.t
             FOR EACH ROW EXECUTE FUNCTION sqz_race_t.f();",
    )
    .await
    .unwrap();
    let mut server = server().await;
    server
        .run("BEGIN ISOLATION LEVEL REPEATABLE READ", 10)
        .await
        .unwrap();
    server.run("SELECT 1", 10).await.unwrap();
    db.batch_execute(
        "DROP INDEX sqz_race_t.t_n; DROP TRIGGER t_f ON sqz_race_t.t;
         ALTER TABLE sqz_race_t.t DROP CONSTRAINT positive;",
    )
    .await
    .unwrap();
    let table = server.table("sqz_race_t", "t").await;
    server.run("ROLLBACK", 10).await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_race_t CASCADE;")
        .await
        .unwrap();
    let details = table.unwrap().unwrap().details;
    let indexes: Vec<&str> = details.indexes.iter().map(|i| &*i.name).collect();
    assert_eq!(indexes, ["t_pkey"]);
    assert_eq!(details.triggers, []);
    // A constraint's definition is read from the snapshot, so it still
    // shows, as it was when the read began. (PostgreSQL 18 also lists
    // each NOT NULL as a constraint; the screens show those as columns.)
    let shown = details
        .constraints
        .iter()
        .filter(|c| c.kind != sequelizer_engine::ConstraintKind::NotNull)
        .count();
    assert_eq!(shown, 2);
}

/// A query compared across environments is read read-only: its first rows,
/// and nothing a write could do, however it is written.
#[tokio::test]
async fn a_compared_query_is_read_read_only() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_ro CASCADE; CREATE SCHEMA sqz_ro;
         CREATE TABLE sqz_ro.t (id int PRIMARY KEY);
         INSERT INTO sqz_ro.t SELECT generate_series(1, 20);
         CREATE SEQUENCE sqz_ro.s;",
    )
    .await
    .unwrap();
    let server = server().await;
    let (columns, page) = server
        .read_only_rows("SELECT id FROM sqz_ro.t ORDER BY id", 5)
        .await
        .unwrap();
    let refused = [
        "UPDATE sqz_ro.t SET id = id + 100",
        "WITH gone AS (DELETE FROM sqz_ro.t RETURNING id) SELECT * FROM gone",
        "SELECT nextval('sqz_ro.s')",
        "SELECT 1; DELETE FROM sqz_ro.t",
    ]
    .map(|sql| server.read_only_rows(sql, 5));
    let mut errors = Vec::new();
    for read in refused {
        errors.push(read.await.is_err());
    }
    let left = db
        .query_one("SELECT count(*), max(id) FROM sqz_ro.t", &[])
        .await
        .unwrap();
    let sequence: i64 = db
        .query_one("SELECT last_value FROM sqz_ro.s", &[])
        .await
        .unwrap()
        .get(0);
    let after = server
        .read_only_rows("SELECT 1", 1)
        .await
        .map(|(_, p)| p.rows());
    let outside = !server.inside_transaction().await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_ro CASCADE;")
        .await
        .unwrap();
    assert_eq!(columns.len(), 1);
    assert_eq!(page.rows(), 5);
    assert_eq!(errors, [true, true, true, true]);
    assert_eq!((left.get::<_, i64>(0), left.get::<_, i32>(1)), (20, 20));
    assert_eq!(sequence, 1);
    assert_eq!(after.unwrap(), 1);
    assert!(outside);
}

/// The newest rows by key come newest first, with the key's columns found.
#[tokio::test]
async fn the_newest_rows_come_newest_first() {
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_newest CASCADE; CREATE SCHEMA sqz_newest;
         CREATE TABLE sqz_newest.t (note text, id bigint PRIMARY KEY);
         INSERT INTO sqz_newest.t SELECT 'n' || g, g FROM generate_series(1, 20) g;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let key = server
        .table("sqz_newest", "t")
        .await
        .unwrap()
        .unwrap()
        .key
        .unwrap();
    let query = TableQuery {
        schema: "sqz_newest",
        table: "t",
        key: &key,
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    let newest = server.newest_table_rows(&query, 3).await;
    db.batch_execute("DROP SCHEMA sqz_newest CASCADE;")
        .await
        .unwrap();
    let newest = newest.unwrap();
    assert_eq!(&*newest.key_at, [1]);
    let ids: Vec<&str> = (0..newest.first.rows())
        .map(|row| match newest.first.cell(row, 1) {
            Some(Cell::Text { text, .. }) => text,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids, ["20", "19", "18"]);
}

/// A text key's newest rows are read in byte order ("C"), whatever the
/// column's collation, so two servers agree on which rows are newest.
#[tokio::test]
async fn a_text_keys_newest_rows_come_in_byte_order() {
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_bytes CASCADE; CREATE SCHEMA sqz_bytes;
         CREATE TABLE sqz_bytes.t (code text COLLATE \"default\" PRIMARY KEY);
         INSERT INTO sqz_bytes.t VALUES ('a'), ('B'), ('é'), ('z');",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let key = server
        .table("sqz_bytes", "t")
        .await
        .unwrap()
        .unwrap()
        .key
        .unwrap();
    let query = TableQuery {
        schema: "sqz_bytes",
        table: "t",
        key: &key,
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    let newest = server.newest_table_rows(&query, 4).await;
    db.batch_execute("DROP SCHEMA sqz_bytes CASCADE;")
        .await
        .unwrap();
    let newest = newest.unwrap();
    let codes: Vec<&str> = (0..newest.first.rows())
        .map(|row| match newest.first.cell(row, 0) {
            Some(Cell::Text { text, .. }) => text,
            other => panic!("{other:?}"),
        })
        .collect();
    // The database's own (en_US) order would be z, é, B, a.
    assert_eq!(codes, ["é", "z", "a", "B"]);
}

/// Data reads a table by its key: every row once, in key order, whatever
/// its key holds; a jump far ahead lands on the same rows as reading up to
/// it; the count is the table's.
#[tokio::test]
async fn a_table_is_paged_by_its_key_with_far_jumps_and_odd_values() {
    use sequelizer_pg::keyset::{TableQuery, last_key};

    let db = admin().await;
    db.batch_execute(
        r"DROP SCHEMA IF EXISTS sqz_keys CASCADE; CREATE SCHEMA sqz_keys;
         CREATE TABLE sqz_keys.k (region text, at timestamptz, n int,
                                  PRIMARY KEY (region, at));
         INSERT INTO sqz_keys.k
         SELECT (ARRAY['eu', 'us', 'it''s', 'back\slash', '日本'])[1 + g % 5],
                TIMESTAMPTZ '2026-01-01 00:00:00.123456+00' + g * INTERVAL '1 minute', g
         FROM generate_series(1, 1000) g;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let table = server.table("sqz_keys", "k").await.unwrap().unwrap();
    let key = table.key.unwrap();
    let names: Vec<&str> = key.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["region", "at"]);

    let k = TableQuery {
        schema: "sqz_keys",
        table: "k",
        key: &key,
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    let open = server.open_table_rows(&k, 100).await.unwrap();
    assert_eq!(&*open.key_at, [0, 1]);
    let n_of = |page: &sequelizer_pg::Page| -> Vec<String> {
        (0..page.rows())
            .map(|row| match page.cell(row, 2) {
                Some(Cell::Text { text, .. }) => text.to_owned(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let mut pages = vec![open.first];
    loop {
        let last = pages.last().unwrap();
        if last.rows() < 100 {
            break;
        }
        let after = last_key(last, &open.key_at).unwrap();
        let start = last.start + 100;
        let page = server
            .table_page(&k, Some(&after), 0, start, 100, 3)
            .await
            .unwrap();
        pages.push(page);
    }
    let read: Vec<String> = pages.iter().flat_map(n_of).collect();
    let expected: Vec<String> = db
        .query("SELECT n::text FROM sqz_keys.k ORDER BY region, at", &[])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(read.len(), 1000);
    assert_eq!(read, expected, "every row once, in key order");

    // Rows 700 to 799, from the end of the third page (row 300): skip 400.
    let after = last_key(&pages[2], &open.key_at).unwrap();
    let far = server
        .table_page(&k, Some(&after), 400, 700, 100, 3)
        .await
        .unwrap();
    assert_eq!(far.start, 700);
    assert_eq!(n_of(&far), expected[700..800]);
    assert_eq!(server.count_table(&k).await.unwrap(), 1000);
    db.batch_execute("DROP SCHEMA sqz_keys CASCADE")
        .await
        .unwrap();
}

/// The key is the primary key, else the narrowest plain unique index on
/// NOT NULL columns; a unique index on an expression, with a predicate, or
/// on a column that may be null tells rows apart only some of the time,
/// so none of those is a key.
#[tokio::test]
async fn the_key_is_the_primary_or_a_plain_unique_not_null_index() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_kc CASCADE; CREATE SCHEMA sqz_kc;
         CREATE TABLE sqz_kc.pk (a int NOT NULL UNIQUE, id int PRIMARY KEY);
         CREATE TABLE sqz_kc.uniq (x int NOT NULL, y int NOT NULL, z int,
                                   UNIQUE (x, y), UNIQUE (y), UNIQUE (z));
         CREATE TABLE sqz_kc.loose (x text NOT NULL, y int NOT NULL);
         CREATE UNIQUE INDEX ON sqz_kc.loose (lower(x));
         CREATE UNIQUE INDEX ON sqz_kc.loose (y) WHERE y > 0;
         CREATE TABLE sqz_kc.heap (x int);",
    )
    .await
    .unwrap();
    let server = server().await;
    let key_of = async |name: &str| {
        server
            .table("sqz_kc", name)
            .await
            .unwrap()
            .unwrap()
            .key
            .map(|k| {
                k.columns
                    .iter()
                    .map(|c| c.name.to_string())
                    .collect::<Vec<_>>()
            })
    };
    assert_eq!(key_of("pk").await, Some(vec!["id".to_owned()]));
    assert_eq!(key_of("uniq").await, Some(vec!["y".to_owned()]));
    assert_eq!(key_of("loose").await, None);
    assert_eq!(key_of("heap").await, None);
    db.batch_execute("DROP SCHEMA sqz_kc CASCADE")
        .await
        .unwrap();
}

/// A page read that fails inside the person's own transaction undoes only
/// itself: their transaction carries on, and the driver knows when it
/// ends.
#[tokio::test]
async fn a_failed_page_inside_the_persons_transaction_leaves_it_usable() {
    use sequelizer_pg::keyset::{KeyColumn, RowKey, TableQuery};

    let mut server = server().await;
    let key = RowKey {
        columns: vec![KeyColumn {
            name: "id".into(),
            type_name: "int".into(),
        }],
    };
    let gone = TableQuery {
        schema: "sqz_nowhere",
        table: "gone",
        key: &key,
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    assert!(!server.inside_transaction().await.unwrap());
    server.run("BEGIN", 10).await.unwrap();
    assert!(server.inside_transaction().await.unwrap());
    let failed = server.table_page(&gone, None, 0, 0, 10, 1).await;
    assert_eq!(
        failed.unwrap_err().sql_state(),
        Some("42P01"),
        "the read's own error"
    );
    let Outcome::Rows(rows) = server.run("SELECT 1", 10).await.unwrap() else {
        panic!("SELECT 1 returned no rows");
    };
    assert_eq!(rows.first.rows(), 1, "the transaction is still usable");
    server.close_rows().await.unwrap();
    server.run("COMMIT", 10).await.unwrap();
    assert!(!server.inside_transaction().await.unwrap());
    // Outside a transaction the read is sent as it is.
    assert!(server.table_page(&gone, None, 0, 0, 10, 1).await.is_err());
    assert!(!server.inside_transaction().await.unwrap());
}

/// The other kinds' screens: one schema with a view, materialized views,
/// functions, sequences and types to read back.
const OBJECTS_SETUP: &str = "DROP SCHEMA IF EXISTS sqz_kinds CASCADE;
     DROP ROLE IF EXISTS sqz_kinds_agent;
     CREATE ROLE sqz_kinds_agent NOLOGIN;
     CREATE SCHEMA sqz_kinds;
     GRANT USAGE ON SCHEMA sqz_kinds TO sqz_kinds_agent;
     CREATE TABLE sqz_kinds.customers (id bigint PRIMARY KEY, email text);
     CREATE TABLE sqz_kinds.orders (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                                  customer_id bigint, status text);
     INSERT INTO sqz_kinds.orders (customer_id, status)
         SELECT g % 7, (ARRAY['pending', 'paid', 'refunded', 'canceled'])[1 + g % 4]
         FROM generate_series(1, 400) g;
     ANALYZE sqz_kinds.orders;
     GRANT SELECT ON sqz_kinds.orders TO sqz_kinds_agent;
     CREATE VIEW sqz_kinds.order_summary AS
         SELECT o.id, c.email FROM sqz_kinds.orders o JOIN sqz_kinds.customers c ON c.id = o.customer_id;
     GRANT SELECT ON sqz_kinds.order_summary TO sqz_kinds_agent;
     CREATE VIEW sqz_kinds.weekly AS SELECT email FROM sqz_kinds.order_summary;
     CREATE MATERIALIZED VIEW sqz_kinds.daily AS
         SELECT status, count(*) AS n FROM sqz_kinds.orders GROUP BY status;
     CREATE UNIQUE INDEX daily_status_key ON sqz_kinds.daily (status);
     CREATE MATERIALIZED VIEW sqz_kinds.later AS SELECT 1 AS one WITH NO DATA;
     CREATE FUNCTION sqz_kinds.refund(order_id bigint) RETURNS void LANGUAGE plpgsql
         SECURITY DEFINER AS 'BEGIN UPDATE sqz_kinds.orders SET status = ''refunded'' WHERE id = order_id; END';
     CREATE FUNCTION sqz_kinds.twice(n int) RETURNS int LANGUAGE sql IMMUTABLE
         SET search_path = pg_catalog AS 'SELECT n * 2';
     REVOKE EXECUTE ON FUNCTION sqz_kinds.twice(int) FROM PUBLIC;
     GRANT EXECUTE ON FUNCTION sqz_kinds.twice(int) TO sqz_kinds_agent;
     CREATE TABLE sqz_kinds.events (id serial PRIMARY KEY);
     SELECT setval('sqz_kinds.events_id_seq', 1500000000);
     CREATE SEQUENCE sqz_kinds.loose;
     CREATE TYPE sqz_kinds.order_status AS ENUM ('pending', 'paid', 'refunded');
     CREATE TYPE sqz_kinds.unused AS ENUM ('a');
     CREATE TABLE sqz_kinds.uses (s sqz_kinds.order_status[]);
     CREATE DOMAIN sqz_kinds.positive AS int NOT NULL CHECK (VALUE > 0);
     CREATE TYPE sqz_kinds.pair AS (a int, b text);
     CREATE TYPE sqz_kinds.span AS RANGE (subtype = float8);";

// A part of `other_kinds_details_come_back_in_one_go`, which runs it.
#[cfg(test)]
async fn a_views_details_say_what_it_reads_and_whom_it_shows_what(
    db: &tokio_postgres::Client,
    server: &Server,
) {
    use sequelizer_engine::{ObjectDetails, ObjectKind};

    let Some(ObjectDetails::View(view)) = server
        .object("sqz_kinds", "order_summary", ObjectKind::View)
        .await
        .unwrap()
    else {
        panic!("no view");
    };
    assert!(
        view.definition.contains("JOIN sqz_kinds.customers c"),
        "{}",
        view.definition
    );
    let columns: Vec<(&str, &str)> = view
        .columns
        .iter()
        .map(|c| (&*c.name, &*c.type_name))
        .collect();
    assert_eq!(columns, [("id", "bigint"), ("email", "text")]);
    assert_eq!(
        &*view.reads,
        ["sqz_kinds.customers".into(), "sqz_kinds.orders".into()]
    );
    let users: Vec<(&str, &str)> = view.used_by.iter().map(|d| (&*d.kind, &*d.name)).collect();
    assert_eq!(users, [("view", "sqz_kinds.weekly")]);
    let exposed: Vec<(&str, &str)> = view.exposes.iter().map(|e| (&*e.role, &*e.table)).collect();
    assert_eq!(exposed, [("sqz_kinds_agent", "sqz_kinds.customers")]);
    let pg15 = server.version().major >= 15;
    assert_eq!(view.runs_as_owner, pg15.then_some(true));
    if pg15 {
        db.batch_execute("ALTER VIEW sqz_kinds.order_summary SET (security_invoker = on)")
            .await
            .unwrap();
        let Some(ObjectDetails::View(view)) = server
            .object("sqz_kinds", "order_summary", ObjectKind::View)
            .await
            .unwrap()
        else {
            panic!("no view");
        };
        assert_eq!(view.runs_as_owner, Some(false));
        assert!(view.exposes.is_empty(), "the reader's own rights apply");
    }
    assert_eq!(
        server
            .object("sqz_kinds", "nothing", ObjectKind::View)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        server
            .object("sqz_kinds", "daily", ObjectKind::View)
            .await
            .unwrap(),
        None,
        "a materialized view isn't a view"
    );
}

// A part of `other_kinds_details_come_back_in_one_go`, which runs it.
#[cfg(test)]
async fn a_materialized_view_says_whether_it_can_refresh_concurrently(server: &Server) {
    use sequelizer_engine::{ObjectDetails, ObjectKind};

    let read = async |name: &str| {
        let Some(ObjectDetails::Materialized(view)) = server
            .object("sqz_kinds", name, ObjectKind::MaterializedView)
            .await
            .unwrap()
        else {
            panic!("no materialized view {name}");
        };
        view
    };
    let daily = read("daily").await;
    assert!(daily.populated && daily.bytes > 0);
    assert_eq!(daily.unique_index.as_deref(), Some("daily_status_key"));
    assert_eq!(daily.reads.len(), 1);
    assert_eq!(&*daily.reads[0].0, "sqz_kinds.orders");
    assert!(daily.reads[0].1 > 0, "the table's size");
    let later = read("later").await;
    assert!(!later.populated);
    assert_eq!(later.unique_index, None);
    assert_eq!(later.reads, []);
}

// A part of `other_kinds_details_come_back_in_one_go`, which runs it.
#[cfg(test)]
async fn a_functions_details_say_who_may_run_it_and_how(server: &Server) {
    use sequelizer_engine::{Calls, ObjectDetails, ObjectKind, SearchPath, Volatility};

    let read = async |name: &str| {
        let Some(ObjectDetails::Function(f)) = server
            .object("sqz_kinds", name, ObjectKind::Function)
            .await
            .unwrap()
        else {
            panic!("no function {name}");
        };
        f
    };
    let refund = read("refund(order_id bigint)").await;
    assert_eq!(&*refund.signature, "refund(order_id bigint)");
    assert_eq!((&*refund.kind, &*refund.language), ("function", "plpgsql"));
    assert_eq!(refund.volatility, Volatility::Volatile);
    assert!(refund.security_definer && refund.owner_superuser && refund.public_execute);
    assert_eq!(refund.returns.as_deref(), Some("void"));
    assert_eq!(refund.search_path, SearchPath::Callers);
    assert!(
        refund
            .source
            .as_deref()
            .unwrap()
            .starts_with("CREATE OR REPLACE FUNCTION sqz_kinds.refund(order_id bigint)")
    );
    // The test servers count no function calls (track_functions = none).
    assert_eq!(refund.calls, Calls::NotTracked);

    let twice = read("twice(n integer)").await;
    assert_eq!(twice.volatility, Volatility::Immutable);
    assert!(!twice.security_definer && !twice.public_execute);
    assert_eq!(twice.executable_by, Some(vec!["sqz_kinds_agent".into()]));
    assert_eq!(twice.search_path, SearchPath::Fixed("pg_catalog".into()));
    assert_eq!(
        server
            .object("sqz_kinds", "twice(bigint)", ObjectKind::Function)
            .await
            .unwrap(),
        None,
        "found by its argument types"
    );
}

// A part of `other_kinds_details_come_back_in_one_go`, which runs it.
#[cfg(test)]
async fn sequences_say_how_close_each_is_to_its_columns_limit(server: &Server) {
    use sequelizer_engine::{ObjectDetails, ObjectKind};

    let Some(ObjectDetails::Sequences(all)) = server
        .object("sqz_kinds", "loose", ObjectKind::Sequence)
        .await
        .unwrap()
    else {
        panic!("no sequences");
    };
    let names: Vec<&str> = all.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["events_id_seq", "loose", "orders_id_seq"]);
    let events = &all[0];
    assert_eq!(events.column.as_deref(), Some("events.id"));
    assert!(!events.identity);
    assert_eq!(&*events.type_name, "integer");
    assert_eq!(events.last_value, Some(1_500_000_000));
    assert_eq!(events.limit, 2_147_483_647, "the column's type limits it");
    let loose = &all[1];
    assert_eq!((loose.column.as_deref(), loose.last_value), (None, None));
    assert_eq!(loose.limit, i64::MAX);
    let orders = &all[2];
    assert!(orders.identity);
    assert_eq!(&*orders.type_name, "bigint");
    assert_eq!(orders.last_value, Some(400));
}

// A part of `other_kinds_details_come_back_in_one_go`, which runs it.
#[cfg(test)]
async fn a_types_details_show_its_shape_its_users_and_lookalike_columns(server: &Server) {
    use sequelizer_engine::{ObjectDetails, ObjectKind, TypeShape};

    let read = async |name: &str| {
        let Some(ObjectDetails::Type(t)) = server
            .object("sqz_kinds", name, ObjectKind::Type)
            .await
            .unwrap()
        else {
            panic!("no type {name}");
        };
        t
    };
    let status = read("order_status").await;
    assert_eq!(
        status.shape,
        TypeShape::Enum(vec!["pending".into(), "paid".into(), "refunded".into()])
    );
    let users: Vec<(&str, &str)> = status
        .used_by
        .iter()
        .map(|d| (&*d.kind, &*d.name))
        .collect();
    assert_eq!(
        users,
        [("column", "sqz_kinds.uses.s")],
        "through its array type"
    );
    assert_eq!(status.similar.len(), 1);
    let similar = &status.similar[0];
    assert_eq!(
        (&*similar.column, &*similar.type_name),
        ("orders.status", "text")
    );
    assert_eq!(similar.shared, 3);
    assert_eq!(&*similar.extra, ["canceled".into()]);

    let unused = read("unused").await;
    assert!(unused.used_by.is_empty() && unused.similar.is_empty());
    assert_eq!(
        read("positive").await.shape,
        TypeShape::Domain {
            base: "integer".into(),
            not_null: true,
            default: None,
            checks: vec!["CHECK ((VALUE > 0))".into()],
        }
    );
    assert_eq!(
        read("pair").await.shape,
        TypeShape::Composite(vec![
            ("a".into(), "integer".into()),
            ("b".into(), "text".into())
        ])
    );
    assert_eq!(
        read("span").await.shape,
        TypeShape::Range {
            subtype: "double precision".into()
        }
    );
    assert_eq!(
        server
            .object("sqz_kinds", "orders", ObjectKind::Type)
            .await
            .unwrap(),
        None,
        "a table's row type isn't listed as a type"
    );
}

/// Each kind's screen, read from one schema set up once.
#[tokio::test]
async fn other_kinds_details_come_back_in_one_go() {
    let db = admin().await;
    db.batch_execute(OBJECTS_SETUP).await.unwrap();
    let server = server().await;
    a_materialized_view_says_whether_it_can_refresh_concurrently(&server).await;
    a_functions_details_say_who_may_run_it_and_how(&server).await;
    sequences_say_how_close_each_is_to_its_columns_limit(&server).await;
    a_types_details_show_its_shape_its_users_and_lookalike_columns(&server).await;
    // Last: it changes the view.
    a_views_details_say_what_it_reads_and_whom_it_shows_what(&db, &server).await;
    db.batch_execute("DROP SCHEMA sqz_kinds CASCADE; DROP ROLE sqz_kinds_agent;")
        .await
        .unwrap();
}

/// Finding a function by its arguments must not print the arguments of
/// every function in the database: one whose type another session is
/// dropping at that moment can't be printed, and the whole read failed
/// ("cache lookup failed for type"). The window is brief, so drops run in
/// a loop for a while beside the lookups. The explorer's listing, which
/// must print every function, survives it too.
#[tokio::test]
async fn a_function_is_found_while_other_types_are_being_dropped() {
    use sequelizer_engine::{ObjectDetails, ObjectKind};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_race_f CASCADE; CREATE SCHEMA sqz_race_f;
         CREATE FUNCTION sqz_race_f.wanted(n int) RETURNS int LANGUAGE sql AS 'SELECT n';",
    )
    .await
    .unwrap();
    // Several sessions each make a batch of types with a function over
    // each, commit, and drop them again, as fast as they can.
    let churners: Vec<_> = (0..4)
        .map(|n| {
            tokio::spawn(async move {
                let db = admin().await;
                let make = (0..20)
                    .map(|i| {
                        format!(
                            "CREATE TYPE sqz_race_f.d{n}_{i} AS (a int);
                             CREATE FUNCTION sqz_race_f.f{n}_{i}(d sqz_race_f.d{n}_{i})
                                 RETURNS int LANGUAGE sql AS 'SELECT 1';"
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let drop = (0..20)
                    .map(|i| format!("DROP TYPE sqz_race_f.d{n}_{i} CASCADE;"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let started = std::time::Instant::now();
                while started.elapsed() < Duration::from_secs(3) {
                    db.batch_execute(&make).await.unwrap();
                    db.batch_execute(&drop).await.unwrap();
                }
            })
        })
        .collect();
    let mut server = server().await;
    let sql =
        sequelizer_pg::open_sql("sqz_race_f", "wanted(n integer)", ObjectKind::Function).unwrap();
    while churners.iter().any(|c| !c.is_finished()) {
        let found = server
            .object("sqz_race_f", "wanted(n integer)", ObjectKind::Function)
            .await;
        assert!(
            matches!(found, Ok(Some(ObjectDetails::Function(_)))),
            "{found:?}"
        );
        let opened = server.run(&sql, 10).await.map(|_| ());
        assert!(opened.is_ok(), "{opened:?}");
        server.close_rows().await.unwrap();
        // The explorer's listing has to print every function, so it asks
        // again when a drop gets in its way.
        let listed = server.objects().await;
        assert!(listed.is_ok(), "{listed:?}");
    }
    for churner in churners {
        churner.await.unwrap();
    }
    db.batch_execute("DROP SCHEMA sqz_race_f CASCADE")
        .await
        .unwrap();
}

/// "Go to anything" finds a view by what its definition reads, ignoring
/// case, whether plain or materialized; `%` and `_` are only themselves.
#[tokio::test]
async fn views_are_found_by_what_their_definitions_mention() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_mention CASCADE; CREATE SCHEMA sqz_mention;
         CREATE TABLE sqz_mention.Ledger_Lines (amount_pct int);
         CREATE VIEW sqz_mention.totals AS SELECT sum(amount_pct) FROM sqz_mention.ledger_lines;
         CREATE MATERIALIZED VIEW sqz_mention.daily AS SELECT amount_pct FROM sqz_mention.ledger_lines;
         CREATE VIEW sqz_mention.other AS SELECT 1 AS amountxpct;",
    )
    .await
    .unwrap();
    let server = server().await;
    let found = server.views_mentioning("LEDGER_lines").await.unwrap();
    let wildcard = server.views_mentioning("amount_pct").await.unwrap();
    let nothing = server.views_mentioning("no such words here").await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_mention CASCADE")
        .await
        .unwrap();
    let names = |found: &[(Box<str>, Box<str>, ObjectKind)]| -> Vec<(String, ObjectKind)> {
        found
            .iter()
            .filter(|(schema, _, _)| &**schema == "sqz_mention")
            .map(|(_, name, kind)| (name.to_string(), *kind))
            .collect()
    };
    assert_eq!(
        names(&found),
        [
            ("daily".to_owned(), ObjectKind::MaterializedView),
            ("totals".to_owned(), ObjectKind::View)
        ]
    );
    // `_` is not a wildcard: `amountxpct` is not found.
    assert_eq!(names(&wildcard).len(), 2);
    assert_eq!(names(&nothing), []);
}

/// The search of view definitions must not fail while another session
/// drops a view: printing each view's definition did ("could not open
/// relation with OID", every run, retries or not), so it searches the
/// stored query instead, which opens nothing.
#[tokio::test]
async fn views_are_searched_while_another_session_drops_one() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_race_v CASCADE; CREATE SCHEMA sqz_race_v;
         CREATE VIEW sqz_race_v.kept AS SELECT 1 AS mention_me;",
    )
    .await
    .unwrap();
    let churn = tokio::spawn(async move {
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(3) {
            db.batch_execute("CREATE VIEW sqz_race_v.brief AS SELECT 1 AS mention_me")
                .await
                .unwrap();
            db.batch_execute("DROP VIEW sqz_race_v.brief")
                .await
                .unwrap();
        }
        db
    });
    let server = server().await;
    while !churn.is_finished() {
        let found = server.views_mentioning("mention_me").await;
        let found = found.unwrap_or_else(|error| panic!("{error:?}"));
        assert!(found.iter().any(|(_, name, _)| &**name == "kept"));
    }
    let db = churn.await.unwrap();
    db.batch_execute("DROP SCHEMA sqz_race_v CASCADE")
        .await
        .unwrap();
}

/// Stop can land anywhere in the round trip that opens a result: before
/// the cursor is declared, while it is, or while the first page is read.
/// Wherever it lands, the connection is left as it was: no transaction of
/// ours left open, and the next statement runs.
#[tokio::test]
async fn a_cancel_landing_anywhere_in_a_run_leaves_the_connection_usable() {
    let mut server = server().await;
    let Outcome::Rows(pid) = server.run("SELECT pg_backend_pid()", 1).await.unwrap() else {
        panic!("no pid");
    };
    let Some(Cell::Text { text, .. }) = pid.first.cell(0, 0) else {
        panic!("no pid");
    };
    let pid: i32 = text.parse().unwrap();
    server.close_rows().await.unwrap();
    let watcher = admin().await;
    for delay in (0..60).step_by(3) {
        let canceller = server.canceller();
        let (ran, stopped) = tokio::join!(server.run("SELECT pg_sleep(2)", 10), async {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            canceller.cancel().await
        });
        stopped.unwrap();
        // As the app does after every Stop.
        server.settle_after_cancel().await.unwrap();
        // Cancelled, or (when the cancel came late) done: either is fine.
        if let Err(error) = &ran {
            assert_eq!(
                error.sql_state(),
                Some("57014"),
                "after {delay} ms: {error}"
            );
        }
        server.close_rows().await.unwrap();
        let next = server.run("SELECT 1", 10).await;
        assert!(
            matches!(next, Ok(Outcome::Rows(_))),
            "after {delay} ms: {next:?}"
        );
        server.close_rows().await.unwrap();
        let state: String = watcher
            .query_one("SELECT state FROM pg_stat_activity WHERE pid = $1", &[&pid])
            .await
            .unwrap()
            .get(0);
        assert_eq!(state, "idle", "after {delay} ms");
    }
}

/// Before each statement the person runs, Sequelizer checks whether a
/// transaction is open, in their session. A function or operator of the
/// same name earlier in their search path (which a database owner can set
/// for everyone) must never be called by it: it would run with their
/// privileges.
///
/// The same functions, made slow instead of failing, are how the other
/// fix here was found: a Stop landing on the check, after the rest of the
/// round trip was sent, left our transaction and cursor open and every
/// later query failed with "cursor already exists". With the check
/// qualified, no test can make a cancel land on it every time: the sweep
/// in `a_cancel_landing_anywhere_in_a_run_leaves_the_connection_usable`
/// cancels at many moments, and the fix was checked by hand on a server
/// under load (600 Stops, nothing left open; before it, about 1 in 300).
#[tokio::test]
async fn the_transaction_check_calls_nothing_the_search_path_finds() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_shadow CASCADE; CREATE SCHEMA sqz_shadow;
         GRANT USAGE ON SCHEMA sqz_shadow TO PUBLIC;
         CREATE FUNCTION sqz_shadow.statement_timestamp() RETURNS timestamptz
           LANGUAGE plpgsql AS $$BEGIN RAISE EXCEPTION 'shadow called'; END$$;
         CREATE FUNCTION sqz_shadow.transaction_timestamp() RETURNS timestamptz
           LANGUAGE plpgsql AS $$BEGIN RAISE EXCEPTION 'shadow called'; END$$;
         CREATE FUNCTION sqz_shadow.differ(timestamptz, timestamptz) RETURNS boolean
           LANGUAGE plpgsql AS $$BEGIN RAISE EXCEPTION 'shadow called'; END$$;
         CREATE OPERATOR sqz_shadow.<> (LEFTARG = timestamptz, RIGHTARG = timestamptz,
           FUNCTION = sqz_shadow.differ);",
    )
    .await
    .unwrap();
    let mut server = server().await;
    server
        .run("SET search_path = sqz_shadow, pg_catalog, public", 1)
        .await
        .unwrap();
    for sql in ["SELECT 42", "SELECT 1", "BEGIN", "SELECT 2", "ROLLBACK"] {
        let ran = server.run(sql, 10).await;
        assert!(ran.is_ok(), "{sql}: {ran:?}");
        server.close_rows().await.unwrap();
    }
    db.batch_execute("DROP SCHEMA sqz_shadow CASCADE")
        .await
        .unwrap();
}

/// Settling after a cancel leaves the session as it was: idle outside a
/// transaction, and inside the person's transaction, that transaction
/// still open and usable.
#[tokio::test]
async fn settling_after_a_cancel_keeps_the_persons_transaction() {
    let mut server = server().await;
    server.settle_after_cancel().await.unwrap();
    for sql in [
        "BEGIN",
        "CREATE TEMP TABLE sqz_settle (n int)",
        "INSERT INTO sqz_settle VALUES (1)",
    ] {
        server.run(sql, 10).await.unwrap();
    }
    server.settle_after_cancel().await.unwrap();
    let Outcome::Rows(rows) = server
        .run("SELECT count(*) FROM sqz_settle", 10)
        .await
        .unwrap()
    else {
        panic!("no rows");
    };
    assert!(matches!(
        rows.first.cell(0, 0),
        Some(Cell::Text { text: "1", .. })
    ));
    server.close_rows().await.unwrap();
    server.run("ROLLBACK", 10).await.unwrap();
}

/// Filters narrow every page, the count and the plan, on every type the
/// grid offers them for; the plan names the index it would use; and the
/// commonest values come from the server's statistics.
#[tokio::test]
async fn a_table_is_read_through_its_filters() {
    use sequelizer_engine::filter::{Filter, Test, Unit};
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(FILTER_TABLE).await.unwrap();
    let mut server = server().await;
    let key = server
        .table("sqz_filter", "orders")
        .await
        .unwrap()
        .unwrap()
        .key
        .unwrap();
    let filter = |column: &str, type_name: &str, test| Filter {
        column: column.into(),
        type_name: type_name.into(),
        test,
    };
    for (f, expected) in filter_cases() {
        let described = f.describe();
        assert_eq!(
            counted(&mut server, &key, &[f]).await.unwrap(),
            expected,
            "{described}"
        );
    }
    // All of them must hold.
    let both = vec![
        filter("status", "text", Test::Equals("paid".into())),
        filter("note", "text", Test::IsNull),
    ];
    assert_eq!(counted(&mut server, &key, &both).await.unwrap(), 166);

    // Paging by key goes on within the filter.
    let query = TableQuery {
        schema: "sqz_filter",
        table: "orders",
        key: &key,
        filters: &both,
        columns: None,
        members: &[],
        order: None,
    };
    let open = server.open_table_rows(&query, 100).await.unwrap();
    assert_eq!(open.first.rows(), 100);
    let after = sequelizer_pg::keyset::last_key(&open.first, &open.key_at).unwrap();
    let rest = server
        .table_page(&query, Some(&after), 0, 100, 100, open.columns.len())
        .await
        .unwrap();
    assert_eq!(rest.rows(), 66);

    // The plan: an estimate, and the index on placed_at when it helps.
    let recent = vec![filter(
        "placed_at",
        "timestamp with time zone",
        Test::InLast {
            amount: 1,
            unit: Unit::Hour,
        },
    )];
    let plan = server
        .plan_rows(&TableQuery {
            filters: &recent,
            ..query
        })
        .await
        .unwrap();
    assert!(plan.rows > 0 && plan.rows < 2000, "{plan:?}");
    assert!(
        plan.index
            .as_deref()
            .is_some_and(|i| i.contains("placed_at")),
        "{plan:?}"
    );
    let scan = server
        .plan_rows(&TableQuery {
            filters: &[filter("note", "text", Test::Contains("x".into()))],
            ..query
        })
        .await
        .unwrap();
    assert_eq!(scan.index, None);

    // The commonest values, from the last ANALYZE, with their shares.
    let common = server
        .common_values("sqz_filter", "orders", "status")
        .await
        .unwrap();
    let values: Vec<&str> = common.iter().map(|(v, _)| &**v).collect();
    assert_eq!(values.len(), 4, "{common:?}");
    assert!(values.contains(&"o'k"));
    assert!(common.iter().all(|(_, share)| (*share - 0.25).abs() < 0.01));
    assert_eq!(
        server
            .common_values("sqz_filter", "orders", "nowhere")
            .await
            .unwrap(),
        []
    );
    db.batch_execute("DROP SCHEMA sqz_filter CASCADE")
        .await
        .unwrap();
}

/// 2,000 orders whose counts under each filter are known.
const FILTER_TABLE: &str = "DROP SCHEMA IF EXISTS sqz_filter CASCADE; CREATE SCHEMA sqz_filter;
         CREATE TABLE sqz_filter.orders (
           id bigint PRIMARY KEY, status text NOT NULL, total numeric(10,2),
           placed_at timestamptz NOT NULL, meta jsonb, note text);
         INSERT INTO sqz_filter.orders
           SELECT g, (ARRAY['pending','paid','cancelled','o''k'])[1 + g % 4],
                  g * 1.5, now() - g * interval '1 minute',
                  pg_catalog.jsonb_build_object('device', CASE WHEN g % 10 = 0 THEN 'iOS' ELSE 'web' END),
                  CASE WHEN g % 3 = 0 THEN NULL ELSE 'note ' || g END
           FROM generate_series(1, 2000) g;
         CREATE INDEX ON sqz_filter.orders (placed_at);
         ANALYZE sqz_filter.orders;";

/// Each filter on `sqz_filter.orders`, with the rows that pass it.
fn filter_cases() -> Vec<(sequelizer_engine::filter::Filter, u64)> {
    use sequelizer_engine::filter::{Filter, Test, Unit};

    let filter = |column: &str, type_name: &str, test| Filter {
        column: column.into(),
        type_name: type_name.into(),
        test,
    };
    vec![
        (filter("status", "text", Test::Equals("paid".into())), 500),
        (
            filter("status", "text", Test::NotEquals("paid".into())),
            1500,
        ),
        (
            filter(
                "status",
                "text",
                Test::OneOf(["pending".into(), "o'k".into()].into()),
            ),
            1000,
        ),
        (
            filter("total", "numeric(10,2)", Test::Above("2997".into())),
            2,
        ),
        (filter("total", "numeric(10,2)", Test::Below("3".into())), 1),
        (filter("note", "text", Test::IsNull), 666),
        (filter("note", "text", Test::IsNotNull), 1334),
        // 19, 190 to 199 and 1900 to 1999, less every third (NULL there).
        (filter("note", "text", Test::Contains("NOTE 19".into())), 75),
        (filter("meta", "jsonb", Test::Contains("ios".into())), 200),
        (
            filter(
                "placed_at",
                "timestamp with time zone",
                Test::InLast {
                    amount: 1,
                    unit: Unit::Hour,
                },
            ),
            59,
        ),
    ]
}

/// The rows of `sqz_filter.orders` that pass `filters`, counted.
async fn counted(
    server: &mut Server,
    key: &sequelizer_pg::keyset::RowKey,
    filters: &[sequelizer_engine::filter::Filter],
) -> Result<u64, Error> {
    let query = sequelizer_pg::keyset::TableQuery {
        schema: "sqz_filter",
        table: "orders",
        key,
        filters,
        columns: None,
        members: &[],
        order: None,
    };
    server.count_table(&query).await
}

/// A peek at a cell: its value whole, by the row's key (a page cuts long
/// ones), what a foreign key points to, and a JSON value filtered by its
/// path. The foreign key's other end comes with its schema and name.
#[tokio::test]
async fn a_cell_is_read_whole_and_a_key_followed() {
    use sequelizer_engine::filter::{Filter, Test};
    use sequelizer_pg::keyset::{RowValue, TableQuery};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_cell CASCADE; CREATE SCHEMA sqz_cell;
         CREATE TABLE sqz_cell.\"Customers\" (id bigint PRIMARY KEY, email text, since date);
         INSERT INTO sqz_cell.\"Customers\" VALUES (7, 'a@example.com', '2023-04-18');
         CREATE TABLE sqz_cell.orders (
           id bigint PRIMARY KEY, customer_id bigint REFERENCES sqz_cell.\"Customers\",
           meta jsonb, note text);
         INSERT INTO sqz_cell.orders VALUES
           (1, 7, '{\"device\": {\"os\": \"iOS\"}}', repeat('x', 100000)),
           (2, 7, '{\"device\": {\"os\": \"web\"}}', NULL),
           (3, NULL, '{\"device\": {\"os\": \"iOS\"}, \"o''k\": [1]}', 'short');",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let table = server.table("sqz_cell", "orders").await.unwrap().unwrap();
    let query = TableQuery {
        schema: "sqz_cell",
        table: "orders",
        key: table.key.as_ref().unwrap(),
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    // Whole, not cut; NULL as NULL; a row that's gone as gone.
    let value = |key: &'static str| {
        let query = &query;
        let server = &server;
        async move {
            server
                .row_value(query, &[key.into()], "note")
                .await
                .unwrap()
        }
    };
    assert!(matches!(value("1").await, RowValue::Text(v) if v.len() == 100_000));
    assert_eq!(value("2").await, RowValue::Null);
    assert_eq!(value("9").await, RowValue::Gone);
    // The foreign key's other end, by schema and name as they are.
    let reference = table
        .details
        .points_to
        .iter()
        .find(|r| r.columns == ["customer_id".into()])
        .unwrap();
    assert_eq!(&*reference.other_schema, "sqz_cell");
    assert_eq!(&*reference.other_name, "Customers");
    let row = server
        .referenced_row(
            &reference.other_schema,
            &reference.other_name,
            &[("id".into(), "bigint".into())],
            &["7".into()],
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row,
        [
            ("id".into(), Some("7".into())),
            ("email".into(), Some("a@example.com".into())),
            ("since".into(), Some("2023-04-18".into())),
        ]
    );
    assert_eq!(
        server
            .referenced_row(
                "sqz_cell",
                "Customers",
                &[("id".into(), "bigint".into())],
                &["8".into()]
            )
            .await
            .unwrap(),
        None
    );
    // A JSON value, by its path.
    let ios = [Filter {
        column: "meta".into(),
        type_name: "jsonb".into(),
        test: Test::PathEquals {
            path: ["device".into(), "os".into()].into(),
            value: "iOS".into(),
        },
    }];
    assert_eq!(
        server
            .count_table(&TableQuery {
                filters: &ios,
                ..query
            })
            .await
            .unwrap(),
        2
    );
    db.batch_execute("DROP SCHEMA sqz_cell CASCADE")
        .await
        .unwrap();
}

/// Rows in a column's order: by its values, not by the text a page shows,
/// and by their key where it is the same, so no row is on two pages.
#[tokio::test]
async fn rows_come_in_a_columns_order() {
    use sequelizer_engine::json::Step;
    use sequelizer_engine::rows::{Member, Order};
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_order CASCADE; CREATE SCHEMA sqz_order;
         CREATE TABLE sqz_order.\"Sales\" (id int PRIMARY KEY, \"Amount\" int, doc jsonb, raw json);
         INSERT INTO sqz_order.\"Sales\" VALUES (1, 9, '{\"a\": \"c\"}', '{}'), (2, 100, NULL, '{}'),
           (3, 10, '{\"a\": \"b\"}', '{}'), (4, 9, '{\"a\": \"a\"}', '{}');",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let table = server.table("sqz_order", "Sales").await.unwrap().unwrap();
    let columns: Vec<Box<str>> = ["id", "Amount"].map(Box::from).into();
    let members = [Member::of("doc", &[Step::Key("a".into())])];
    let by = |column: &str, descending| Order {
        column: column.into(),
        descending,
    };
    for (order, ids) in [
        (by("Amount", false), "1432"),
        (by("Amount", true), "2314"),
        (by("id", true), "4321"),
        (by("doc.a", false), "4312"),
    ] {
        let query = TableQuery {
            schema: "sqz_order",
            table: "Sales",
            key: table.key.as_ref().unwrap(),
            filters: &[],
            columns: Some(&columns),
            members: &members,
            order: Some(&order),
        };
        let first = server.open_table_rows(&query, 2).await.unwrap().first;
        let next = server.table_page(&query, None, 2, 2, 2, 3).await.unwrap();
        let read: String = [(&first, 0), (&first, 1), (&next, 0), (&next, 1)]
            .iter()
            .map(|(page, row)| match page.cell(*row, 0) {
                Some(Cell::Text { text, .. }) => text,
                _ => "-",
            })
            .collect();
        assert_eq!(read, ids, "{order:?}");
    }
    db.batch_execute("DROP SCHEMA sqz_order CASCADE")
        .await
        .unwrap();
}

/// A login with SELECT on some columns only: the details say which, and
/// reading just those by key works where `SELECT *` is refused.
#[tokio::test]
async fn a_login_reads_only_the_columns_it_may() {
    use sequelizer_pg::ConnectOptions;
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_cols CASCADE; CREATE SCHEMA sqz_cols;
         CREATE TABLE sqz_cols.cards (id bigint PRIMARY KEY, brand text, number text, last4 text);
         INSERT INTO sqz_cols.cards VALUES (1, 'visa', '4111111111111111', '1111');
         DROP ROLE IF EXISTS sqz_cols_ro;
         CREATE ROLE sqz_cols_ro LOGIN PASSWORD 'sqz';
         GRANT USAGE ON SCHEMA sqz_cols TO sqz_cols_ro;
         GRANT SELECT (id, brand, last4) ON sqz_cols.cards TO sqz_cols_ro;",
    )
    .await
    .unwrap();
    let options = ConnectOptions::new("127.0.0.1", "sqz_cols_ro", "postgres")
        .with_port(setup::port())
        .with_password("sqz")
        .with_tls(Tls::Off);
    let mut server = Server::connect(&options).await.unwrap();
    let table = server.table("sqz_cols", "cards").await.unwrap().unwrap();
    let readable: Vec<(&str, bool)> = table
        .details
        .columns
        .iter()
        .map(|c| (&*c.name, c.readable))
        .collect();
    assert_eq!(
        readable,
        [
            ("id", true),
            ("brand", true),
            ("number", false),
            ("last4", true)
        ]
    );
    let key = table.key.unwrap();
    let columns: [Box<str>; 3] = ["id".into(), "brand".into(), "last4".into()];
    let query = TableQuery {
        schema: "sqz_cols",
        table: "cards",
        key: &key,
        filters: &[],
        columns: Some(&columns),
        members: &[],
        order: None,
    };
    let open = server.open_table_rows(&query, 10).await.unwrap();
    assert_eq!(open.columns.len(), 3);
    assert_eq!(open.first.rows(), 1);
    let everything = TableQuery {
        columns: None,
        ..query
    };
    let refused = server.open_table_rows(&everything, 10).await.unwrap_err();
    assert_eq!(refused.sql_state(), Some("42501"));
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_cols CASCADE; DROP ROLE sqz_cols_ro")
        .await
        .unwrap();
}

/// Edits as the commit dialog shows them, run on `server`, on
/// `schema.orders`.
async fn commit(
    server: &mut Server,
    schema: &str,
    edits: &sequelizer_engine::edit::Edits,
) -> Result<sequelizer_pg::edit::Applied, Error> {
    use sequelizer_pg::edit::{Target, statements};
    use sequelizer_pg::keyset::{KeyColumn, RowKey};

    let key = RowKey {
        columns: vec![KeyColumn {
            name: "id".into(),
            type_name: "bigint".into(),
        }],
    };
    let types = [
        ("id", "bigint"),
        ("status", "text"),
        ("total", "numeric(10,2)"),
        ("owner", "text"),
    ];
    let target = Target {
        schema,
        table: "orders",
        key: &key,
        types: &types,
    };
    let written = statements(&target, edits)?;
    server.apply_edits(&written).await
}

async fn statuses(
    db: &tokio_postgres::Client,
) -> Result<Vec<(i64, String)>, tokio_postgres::Error> {
    Ok(db
        .query("SELECT id, status FROM sqz_edit.orders ORDER BY id", &[])
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect())
}

/// `schema.orders`, three rows, made again.
const EDIT_TABLE: &str = "CREATE TABLE orders (id bigint PRIMARY KEY, status text NOT NULL,
         total numeric(10,2) CHECK (total >= 0), owner text);
     INSERT INTO orders VALUES (1, 'pending', 10, 'ana'), (2, 'paid', 20, 'bo'),
         (3, 'paid', 30, 'ana');";

/// Edits commit together or not at all, and a refusal says why: the row
/// changed since it was read, a constraint failed, or the person's own
/// transaction is open.
#[tokio::test]
async fn edits_commit_together_or_say_why_not() {
    use sequelizer_engine::edit::{Edits, Refusal};
    use sequelizer_pg::edit::Applied;

    let db = admin().await;
    db.batch_execute(&format!(
        "DROP SCHEMA IF EXISTS sqz_edit CASCADE; CREATE SCHEMA sqz_edit;
         SET search_path = sqz_edit; {EDIT_TABLE} RESET search_path;"
    ))
    .await
    .unwrap();
    let mut server = server().await;

    // Two rows changed and one deleted, together.
    let mut edits = Edits::default();
    edits.set(&["1"], "status", Some("pending"), Some("cancelled"));
    edits.set(&["2"], "total", Some("20.00"), Some("25.50"));
    edits.toggle_delete(&["3"]);
    assert_eq!(
        commit(&mut server, "sqz_edit", &edits).await.unwrap(),
        Applied::Done { rows: 3 }
    );
    assert_eq!(
        statuses(&db).await.unwrap(),
        [(1, "cancelled".to_owned()), (2, "paid".to_owned())]
    );

    // Someone changed row 2 after it was read: nothing is committed.
    let mut edits = Edits::default();
    edits.set(&["1"], "status", Some("cancelled"), Some("refunded"));
    edits.set(&["2"], "status", Some("pending"), Some("cancelled"));
    assert_eq!(
        commit(&mut server, "sqz_edit", &edits).await.unwrap(),
        Applied::Refused(Refusal::Stale { statement: 1 })
    );
    assert_eq!(statuses(&db).await.unwrap()[0].1, "cancelled");

    // A constraint: the server's words.
    let mut edits = Edits::default();
    edits.set(&["2"], "total", Some("25.50"), Some("-1"));
    let Applied::Refused(Refusal::Server { message, .. }) =
        commit(&mut server, "sqz_edit", &edits).await.unwrap()
    else {
        panic!("a check constraint refuses a negative total");
    };
    assert!(message.contains("orders_total_check"), "{message}");

    // A new row.
    let mut edits = Edits::default();
    edits.insert(vec![
        ("id".into(), Some("4".into())),
        ("status".into(), Some("new".into())),
    ]);
    assert_eq!(
        commit(&mut server, "sqz_edit", &edits).await.unwrap(),
        Applied::Done { rows: 1 }
    );

    // Inside the person's own transaction nothing runs.
    server.run("BEGIN", 10).await.unwrap();
    let mut edits = Edits::default();
    edits.set(&["4"], "status", Some("new"), Some("paid"));
    assert_eq!(
        commit(&mut server, "sqz_edit", &edits).await.unwrap(),
        Applied::Refused(Refusal::InTransaction)
    );
    server.run("ROLLBACK", 10).await.unwrap();

    drop(server);
    db.batch_execute("DROP SCHEMA sqz_edit CASCADE")
        .await
        .unwrap();
}

/// A login that may change only some columns is told so by the catalog
/// and refused by the server; a row policy refuses a row it may read but
/// not change, and a new value its check fails. The triggers an edit sets
/// off are known from the catalog.
#[tokio::test]
async fn a_limited_login_is_refused_and_told_why() {
    use sequelizer_engine::edit::{Edits, Refusal};
    use sequelizer_pg::ConnectOptions;
    use sequelizer_pg::edit::Applied;

    let db = admin().await;
    db.batch_execute(&format!(
        "DROP SCHEMA IF EXISTS sqz_edit_rls CASCADE; CREATE SCHEMA sqz_edit_rls;
         SET search_path = sqz_edit_rls; {EDIT_TABLE} RESET search_path;
         DROP ROLE IF EXISTS sqz_edit_rw;
         CREATE ROLE sqz_edit_rw LOGIN PASSWORD 'sqz';
         GRANT USAGE ON SCHEMA sqz_edit_rls TO sqz_edit_rw;
         GRANT SELECT, DELETE ON sqz_edit_rls.orders TO sqz_edit_rw;
         GRANT UPDATE (status) ON sqz_edit_rls.orders TO sqz_edit_rw;
         CREATE FUNCTION sqz_edit_rls.touch() RETURNS trigger LANGUAGE plpgsql
             AS $$ BEGIN RETURN NEW; END $$;
         CREATE TRIGGER on_status BEFORE UPDATE OF status ON sqz_edit_rls.orders
             FOR EACH ROW EXECUTE FUNCTION sqz_edit_rls.touch();
         CREATE TRIGGER on_insert AFTER INSERT OR DELETE ON sqz_edit_rls.orders
             FOR EACH ROW EXECUTE FUNCTION sqz_edit_rls.touch();
         CREATE TRIGGER off AFTER UPDATE ON sqz_edit_rls.orders
             FOR EACH ROW EXECUTE FUNCTION sqz_edit_rls.touch();
         ALTER TABLE sqz_edit_rls.orders DISABLE TRIGGER off;"
    ))
    .await
    .unwrap();
    let options = ConnectOptions::new("127.0.0.1", "sqz_edit_rw", "postgres")
        .with_port(setup::port())
        .with_password("sqz")
        .with_tls(Tls::Off);
    let mut limited = Server::connect(&options).await.unwrap();
    let table = limited
        .table("sqz_edit_rls", "orders")
        .await
        .unwrap()
        .unwrap();
    let details = &table.details;
    let updatable: Vec<bool> = details.columns.iter().map(|c| c.updatable).collect();
    assert_eq!(updatable, [false, true, false, false]);
    assert_eq!(
        details.writes,
        sequelizer_engine::Writes {
            insert: false,
            delete: true
        }
    );
    let fired = |test: &dyn Fn(&sequelizer_engine::Trigger) -> bool| -> Vec<&str> {
        details
            .triggers
            .iter()
            .filter(|t| test(t))
            .map(|t| &*t.name)
            .collect()
    };
    assert_eq!(fired(&|t| t.fires_on_update(&["status"])), ["on_status"]);
    assert_eq!(
        fired(&|t| t.fires_on_update(&["total"])),
        Vec::<&str>::new()
    );
    assert_eq!(fired(&|t| t.fires_on_insert()), ["on_insert"]);
    assert_eq!(fired(&|t| t.fires_on_delete()), ["on_insert"]);

    // The total isn't the login's to change.
    let mut edits = Edits::default();
    edits.set(&["1"], "total", Some("10.00"), Some("1"));
    assert!(matches!(
        commit(&mut limited, "sqz_edit_rls", &edits).await.unwrap(),
        Applied::Refused(Refusal::Privilege { statement: 0, .. })
    ));

    // Row security: the login sees every row, may change only its own,
    // and may not mark one stolen.
    db.batch_execute(
        "ALTER TABLE sqz_edit_rls.orders ENABLE ROW LEVEL SECURITY;
         UPDATE sqz_edit_rls.orders SET owner = 'sqz_edit_rw' WHERE id = 1;
         CREATE POLICY reads ON sqz_edit_rls.orders FOR SELECT USING (true);
         CREATE POLICY own ON sqz_edit_rls.orders FOR UPDATE
             USING (owner = current_user) WITH CHECK (status <> 'stolen');",
    )
    .await
    .unwrap();
    let mut edits = Edits::default();
    edits.set(&["2"], "status", Some("paid"), Some("refunded"));
    assert!(matches!(
        commit(&mut limited, "sqz_edit_rls", &edits).await.unwrap(),
        Applied::Refused(Refusal::RowPolicy { statement: 0, .. })
    ));
    let mut edits = Edits::default();
    edits.set(&["1"], "status", Some("pending"), Some("stolen"));
    assert!(matches!(
        commit(&mut limited, "sqz_edit_rls", &edits).await.unwrap(),
        Applied::Refused(Refusal::RowPolicy { statement: 0, .. })
    ));
    let mut edits = Edits::default();
    edits.set(&["1"], "status", Some("pending"), Some("refunded"));
    assert_eq!(
        commit(&mut limited, "sqz_edit_rls", &edits).await.unwrap(),
        Applied::Done { rows: 1 }
    );

    drop(limited);
    db.batch_execute("DROP SCHEMA sqz_edit_rls CASCADE; DROP ROLE sqz_edit_rw")
        .await
        .unwrap();
}

/// An export reads a table's rows by key, a part at a time, through its
/// filters, and writes every value whole: a long one isn't cut as a
/// page for the grid cuts it.
#[tokio::test]
async fn exports_read_parts_by_key_and_keep_long_values_whole() {
    use sequelizer_engine::export::{Format, Kind};
    use sequelizer_engine::filter::{Filter, Test};
    use sequelizer_pg::keyset::{Export, KeyColumn, RowKey, TableQuery};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_export CASCADE; CREATE SCHEMA sqz_export;
         CREATE TABLE sqz_export.notes (id int PRIMARY KEY, body text, n numeric);
         INSERT INTO sqz_export.notes
             SELECT g, CASE WHEN g = 3 THEN repeat('x', 10000) ELSE 'n' || g END, g * 1.5
             FROM generate_series(1, 5) g;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let key = RowKey {
        columns: vec![KeyColumn {
            name: "id".into(),
            type_name: "integer".into(),
        }],
    };
    let filters = [Filter {
        column: "id".into(),
        type_name: "integer".into(),
        test: Test::Above("1".into()),
    }];
    let query = TableQuery {
        schema: "sqz_export",
        table: "notes",
        key: &key,
        filters: &filters,
        columns: None,
        members: &[],
        order: None,
    };
    let columns: Vec<(Box<str>, Kind)> = vec![
        ("id".into(), Kind::Number),
        ("body".into(), Kind::Text),
        ("n".into(), Kind::Number),
    ];
    let (mut text, mut after, mut parts) = (String::new(), None, 0);
    loop {
        let part = server
            .export_part(
                &query,
                after.as_deref(),
                2,
                &columns,
                Export::Text(Format::Csv),
            )
            .await
            .unwrap();
        text.push_str(&part.text);
        parts += 1;
        match part.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let long = "x".repeat(10_000);
    assert_eq!(
        text,
        format!("id,body,n\n2,n2,3.0\n3,{long},4.5\n4,n4,6.0\n5,n5,7.5\n")
    );
    // Two full parts, then one that finds nothing more.
    assert_eq!(parts, 3);

    let part = server
        .export_part(&query, None, 1, &columns, Export::Insert)
        .await
        .unwrap();
    assert_eq!(
        part.text,
        "INSERT INTO sqz_export.notes (id, body, n) VALUES\n  (2, 'n2', 3.0);\n"
    );
    assert_eq!(part.next.as_deref(), Some(&[Box::from("2")][..]));
    db.batch_execute("DROP SCHEMA sqz_export CASCADE")
        .await
        .unwrap();
}

/// How many promotions there are, and the largest discount.
async fn promotions(
    db: &tokio_postgres::Client,
) -> Result<(i64, Option<i32>), tokio_postgres::Error> {
    let row = db
        .query_one(
            "SELECT count(*), max(percent_off) FROM sqz_import.promotions",
            &[],
        )
        .await?;
    Ok((row.get(0), row.get(1)))
}

/// Batches handed over one at a time, as a file's reader would.
struct Batches(std::vec::IntoIter<Vec<sequelizer_engine::import::Record>>);

impl sequelizer_pg::import::Source for Batches {
    fn next(
        &mut self,
    ) -> impl Future<Output = Option<Result<Vec<sequelizer_engine::import::Record>, Box<str>>>> + Send
    {
        std::future::ready(self.0.next().map(Ok))
    }
}

/// A file's records after its header line, in batches of `size`.
fn batches(
    file: &[u8],
    size: usize,
) -> Result<Vec<Vec<sequelizer_engine::import::Record>>, sequelizer_engine::import::Unreadable> {
    use sequelizer_engine::import::{Parser, Record, delimiter_of};
    let mut parser = Parser::new(delimiter_of(file));
    let mut records = Vec::new();
    let mut keep = |r: &Record| records.push(r.clone());
    parser.feed(file, &mut keep)?;
    parser.finish(&mut keep)?;
    Ok(records
        .split_off(1)
        .chunks(size)
        .map(<[Record]>::to_vec)
        .collect())
}

/// Imports `file` (after its header) in batches of two, hearing every
/// step of progress.
async fn import_file(
    server: &mut Server,
    plan: &sequelizer_pg::import::Plan<'_>,
    file: &[u8],
    commit: bool,
) -> Result<sequelizer_pg::import::Imported, Error> {
    let records = batches(file, 2).map_err(|e| Error::Unexpected(e.to_string().into()))?;
    let mut source = Batches(records.into_iter());
    server
        .import(plan, &mut source, &mut |_| true, commit)
        .await
}

/// The promotions file: one good record, one per way to fail, a key
/// repeated, and an update of a row already there.
const PROMOTIONS_FILE: &str = "code,discount,starts,channel\n\
    SPRING10,10,2027-03-01,web\n\
    EASTER5,5,31/03/2027,all\n\
    NEG,-5,2027-03-01,web\n\
    APP,5,2027-03-01,app\n\
    ,5,2027-03-01,web\n\
    SPRING10,15,2027-03-02,web\n\
    OLD1,50,2027-04-01,ios\n";

const PROMOTIONS_COLUMNS: [sequelizer_pg::import::Column<'static>; 4] = [
    sequelizer_pg::import::Column {
        file: 0,
        name: "code",
        type_name: "text",
    },
    sequelizer_pg::import::Column {
        file: 1,
        name: "percent_off",
        type_name: "integer",
    },
    sequelizer_pg::import::Column {
        file: 2,
        name: "starts_on",
        type_name: "date",
    },
    sequelizer_pg::import::Column {
        file: 3,
        name: "channel",
        type_name: "text",
    },
];

/// An import checks every record and says, line by line, why each bad
/// one won't go in: a value that isn't its column's type, a check, a
/// NOT NULL, a key already earlier in the file. A check changes nothing;
/// an import adds and updates the good rows and leaves the bad out.
#[tokio::test]
async fn imports_check_each_record_then_add_the_good_ones() {
    use sequelizer_pg::import::{Imported, Plan};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_import CASCADE; CREATE SCHEMA sqz_import;
         CREATE TABLE sqz_import.promotions (
             code text PRIMARY KEY,
             percent_off int NOT NULL CHECK (percent_off BETWEEN 0 AND 100),
             starts_on date,
             channel text CHECK (channel IN ('web', 'ios', 'android', 'all')));
         INSERT INTO sqz_import.promotions VALUES ('OLD1', 1, NULL, 'web');",
    )
    .await
    .unwrap();
    let file = PROMOTIONS_FILE.as_bytes();
    let plan = Plan {
        schema: "sqz_import",
        table: "promotions",
        columns: &PROMOTIONS_COLUMNS,
        create: false,
        key: &["code"],
    };
    let mut server = server().await;
    server.run("SET DateStyle = 'ISO, MDY'", 1).await.unwrap();
    let Imported::Done(checked) = import_file(&mut server, &plan, file, false).await.unwrap()
    else {
        panic!("no transaction is open");
    };
    assert_eq!((checked.inserted, checked.updated), (1, 1));
    let rejected: Vec<_> = checked
        .rejected
        .iter()
        .map(|r| (r.line, r.column, r.value.as_deref(), &*r.code))
        .collect();
    assert_eq!(
        rejected,
        [
            (3, Some(2), Some("31/03/2027"), "22008"),
            (4, None, None, "23514"),
            (5, None, None, "23514"),
            (6, Some(0), None, "23502"),
            (7, None, None, "23505"),
        ]
    );
    assert!(
        checked
            .rejected
            .iter()
            .any(|r| r.message.contains("promotions_channel_check")),
        "{:?}",
        checked.rejected
    );
    assert_eq!((checked.failed, &*checked.runs), (5, &[(3, 7)][..]));
    // Nothing was written.
    assert_eq!(promotions(&db).await.unwrap(), (1, Some(1)));

    let Imported::Done(done) = import_file(&mut server, &plan, file, true).await.unwrap() else {
        panic!("no transaction is open");
    };
    assert_eq!((done.inserted, done.updated, done.failed), (1, 1, 5));
    assert_eq!(promotions(&db).await.unwrap(), (2, Some(50)));

    // Into a new table, made from the columns' types.
    let plan = Plan {
        table: "spring",
        create: true,
        key: &[],
        ..plan
    };
    let Imported::Done(made) = import_file(&mut server, &plan, file, true).await.unwrap() else {
        panic!("no transaction is open");
    };
    assert_eq!((made.inserted, made.failed), (6, 1));

    // Inside the person's own transaction nothing runs.
    server.run("BEGIN", 1).await.unwrap();
    assert_eq!(
        import_file(&mut server, &plan, file, false).await.unwrap(),
        Imported::InTransaction
    );
    server.run("ROLLBACK", 1).await.unwrap();
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_import CASCADE")
        .await
        .unwrap();
}

/// An import never cuts a value to fit its column: a value too long, or
/// a number too large for its precision, is rejected, as an INSERT of it
/// would be.
#[tokio::test]
async fn imports_never_cut_values_to_fit() {
    use sequelizer_pg::import::{Column, Imported, Plan};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_import_fit CASCADE; CREATE SCHEMA sqz_import_fit;
         CREATE TABLE sqz_import_fit.prices (code text PRIMARY KEY, cc character(2),
             amount numeric(5,2), name character varying(4));",
    )
    .await
    .unwrap();
    let file =
        b"code,cc,amount,name\nA,USA,1.00,ab\nB,US,1234.5,ab\nC,US,1.239,abcde\nD,US,1.239,abcd\n";
    let columns = [
        Column {
            file: 0,
            name: "code",
            type_name: "text",
        },
        Column {
            file: 1,
            name: "cc",
            type_name: "character(2)",
        },
        Column {
            file: 2,
            name: "amount",
            type_name: "numeric(5,2)",
        },
        Column {
            file: 3,
            name: "name",
            type_name: "character varying(4)",
        },
    ];
    let plan = Plan {
        schema: "sqz_import_fit",
        table: "prices",
        columns: &columns,
        create: false,
        key: &["code"],
    };
    let mut server = server().await;
    let Imported::Done(done) = import_file(&mut server, &plan, file, true).await.unwrap() else {
        panic!("no transaction is open");
    };
    let rejected: Vec<_> = done.rejected.iter().map(|r| (r.line, &*r.code)).collect();
    assert_eq!(rejected, [(2, "22001"), (3, "22003"), (4, "22001")]);
    // What fits goes in as an INSERT would put it: rounded to the scale.
    let row = db
        .query_one(
            "SELECT cc, amount::text, name FROM sqz_import_fit.prices",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (
            row.get::<_, String>(0),
            row.get::<_, String>(1),
            row.get::<_, String>(2)
        ),
        ("US".to_owned(), "1.24".to_owned(), "abcd".to_owned())
    );
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_import_fit CASCADE")
        .await
        .unwrap();
}

/// Rows stream in by COPY: tabs, line ends, backslashes, quotes and the
/// text `\N` inside a value arrive as they were in the file; only an
/// empty field is NULL.
#[tokio::test]
async fn imports_keep_every_character_of_a_value() {
    use sequelizer_pg::import::{Column, Imported, Plan};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_import_chars CASCADE; CREATE SCHEMA sqz_import_chars;
         CREATE TABLE sqz_import_chars.notes (n int PRIMARY KEY, body text);",
    )
    .await
    .unwrap();
    let file = "n,body\n1,\"tab\there\"\n2,\"two\r\nlines\"\n3,back\\slash \\N \\t\n4,\"it's \"\"quoted\"\"\"\n5,\n6,ünïcødé ✓\n";
    let columns = [
        Column {
            file: 0,
            name: "n",
            type_name: "integer",
        },
        Column {
            file: 1,
            name: "body",
            type_name: "text",
        },
    ];
    let plan = Plan {
        schema: "sqz_import_chars",
        table: "notes",
        columns: &columns,
        create: false,
        key: &["n"],
    };
    let mut server = server().await;
    let Imported::Done(done) = import_file(&mut server, &plan, file.as_bytes(), true)
        .await
        .unwrap()
    else {
        panic!("no transaction is open");
    };
    assert_eq!((done.inserted, done.failed), (6, 0));
    let bodies: Vec<Option<String>> = db
        .query("SELECT body FROM sqz_import_chars.notes ORDER BY n", &[])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        bodies,
        [
            Some("tab\there".to_owned()),
            Some("two\r\nlines".to_owned()),
            Some("back\\slash \\N \\t".to_owned()),
            Some("it's \"quoted\"".to_owned()),
            None,
            Some("ünïcødé ✓".to_owned()),
        ]
    );
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_import_chars CASCADE")
        .await
        .unwrap();
}

/// Triggers are listed by their name and their table's, and each has its
/// page: what it runs on, its state, and what puts it back as it is.
#[tokio::test]
async fn triggers_are_listed_and_read_on_their_own() {
    use sequelizer_engine::ObjectDetails;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_trig CASCADE; CREATE SCHEMA sqz_trig; SET search_path = sqz_trig;
         CREATE TABLE orders (id int PRIMARY KEY, status text);
         CREATE TABLE lines (id int PRIMARY KEY, \"order\" int REFERENCES orders);
         CREATE TABLE events (id int, at date) PARTITION BY RANGE (at);
         CREATE TABLE events_25 PARTITION OF events FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
         CREATE INDEX events_by_day ON events (at);
         CREATE VIEW open_orders AS SELECT * FROM orders WHERE status = 'open';
         CREATE FUNCTION touch() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN new; END';
         CREATE TRIGGER touch BEFORE INSERT OR UPDATE ON orders FOR EACH ROW EXECUTE FUNCTION touch();
         CREATE TRIGGER touch AFTER DELETE ON lines FOR EACH ROW EXECUTE FUNCTION touch();
         ALTER TABLE lines DISABLE TRIGGER touch;
         CREATE CONSTRAINT TRIGGER late AFTER INSERT ON orders DEFERRABLE
             FOR EACH ROW EXECUTE FUNCTION touch();
         CREATE TRIGGER stamp AFTER INSERT ON events FOR EACH ROW EXECUTE FUNCTION touch();
         CREATE TRIGGER instead INSTEAD OF UPDATE ON open_orders FOR EACH ROW EXECUTE FUNCTION touch();
         COMMENT ON TRIGGER touch ON orders IS 'Keeps it fresh.';",
    )
    .await
    .unwrap();
    let server = server().await;
    let listing = server.objects().await.unwrap();
    let schema = listing.schema("sqz_trig").unwrap();
    let listed: Vec<_> = listing
        .objects()
        .iter()
        .filter(|o| o.schema == schema && o.kind == ObjectKind::Trigger)
        .map(|o| (&*o.name, o.detail.as_deref().unwrap()))
        .collect();
    // Not the ones behind the foreign key, nor the partition's copy.
    assert_eq!(
        listed,
        [
            ("instead on open_orders", "update"),
            ("late on orders", "insert"),
            ("stamp on events", "insert"),
            ("touch on lines", "off"),
            ("touch on orders", "insert, update"),
        ]
    );
    let indexes: Vec<_> = listing
        .objects()
        .iter()
        .filter(|o| o.schema == schema && o.kind == ObjectKind::Index)
        .map(|o| (&*o.name, o.detail.as_deref().unwrap()))
        .collect();
    // The partition's copy is its table's.
    assert_eq!(
        indexes,
        [
            ("events_by_day", "events"),
            ("lines_pkey", "lines"),
            ("orders_pkey", "orders"),
        ]
    );
    let Some(ObjectDetails::Index(key)) = server
        .object("sqz_trig", "orders_pkey", ObjectKind::Index)
        .await
        .unwrap()
    else {
        panic!("an index has a page");
    };
    assert_eq!((&*key.on, key.on_kind), ("orders", ObjectKind::Table));
    assert_eq!(&*key.index.definition, "btree (id)");
    assert!(key.index.constraint && key.index.valid && key.index.scans.is_some());
    for (name, _) in &listed {
        let read = || server.object("sqz_trig", name, ObjectKind::Trigger);
        let Some(ObjectDetails::Trigger(found)) = read().await.unwrap() else {
            panic!("{name} has a page");
        };
        assert!(found.runs.as_deref().unwrap().contains("RETURN new"));
        assert_eq!(
            found.on_kind == ObjectKind::View,
            &*found.on == "open_orders"
        );
        assert_eq!(
            found.comment.as_deref(),
            (*name == "touch on orders").then_some("Keeps it fresh.")
        );
        // What it is opened with in Query runs, and leaves it as it was.
        let sql = sequelizer_pg::ddl::replace_trigger("sqz_trig", &found);
        db.batch_execute(&sql).await.unwrap();
        let Some(ObjectDetails::Trigger(again)) = read().await.unwrap() else {
            panic!("{name} is still there");
        };
        assert_eq!(again.trigger, found.trigger, "{sql}");
    }
    let none = server
        .object("sqz_trig", "touch", ObjectKind::Trigger)
        .await;
    assert_eq!(none.unwrap(), None);
    db.batch_execute("DROP SCHEMA sqz_trig CASCADE")
        .await
        .unwrap();
}

/// How many sessions wait on another, as `blocked` counts them. Never
/// asked inside a transaction: there the server keeps showing the
/// sessions there were at the first look.
async fn waiting(db: &tokio_postgres::Client, blocked: &str) -> Result<i64, tokio_postgres::Error> {
    Ok(db.query_one(blocked, &[]).await?.get(0))
}

/// An import whose app goes away (quit, crashed, the Mac asleep) while
/// the server is working on it ends on the server within seconds, not
/// when the work is done: here it waits on a row another session holds,
/// which would otherwise keep it (and the locks it holds) for as long as
/// that session does.
#[tokio::test]
async fn an_import_ends_on_the_server_when_its_app_goes_away() {
    use sequelizer_pg::import::{Column, Plan};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_import_gone CASCADE; CREATE SCHEMA sqz_import_gone;
         CREATE TABLE sqz_import_gone.codes (code text PRIMARY KEY);",
    )
    .await
    .unwrap();
    // Held, not committed: a separate call, or the table would be in
    // this transaction too.
    db.batch_execute("BEGIN; INSERT INTO sqz_import_gone.codes VALUES ('HELD');")
        .await
        .unwrap();
    let holder: i32 = db
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let watcher = admin().await;
    let blocked = &format!(
        "SELECT count(*) FROM pg_stat_activity WHERE {holder} = ANY(pg_blocking_pids(pid))"
    );
    // The app, on a runtime of its own: shutting that down closes its
    // connection the way a process ending does.
    let (leave, left) = tokio::sync::oneshot::channel::<()>();
    let app = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let columns = [Column {
                file: 0,
                name: "code",
                type_name: "text",
            }];
            let plan = Plan {
                schema: "sqz_import_gone",
                table: "codes",
                columns: &columns,
                create: false,
                key: &["code"],
            };
            let mut server = server().await;
            let importing = import_file(&mut server, &plan, b"code\nHELD\n", true);
            // It never ends on its own: the row it needs is held.
            tokio::select! {
                ended = importing => panic!("{ended:?}"),
                _ = left => {}
            }
        });
        drop(runtime);
    });
    // A busy machine takes a while to get there.
    let started = std::time::Instant::now();
    while waiting(&watcher, blocked).await.unwrap() != 1 {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the import waits on the held row"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    leave.send(()).unwrap();
    tokio::task::spawn_blocking(move || app.join().unwrap())
        .await
        .unwrap();
    let mut left = 1;
    for _ in 0..50 {
        left = waiting(&watcher, blocked).await.unwrap();
        if left == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        left, 0,
        "the server still runs the import of an app that is gone"
    );
    db.batch_execute("ROLLBACK; DROP SCHEMA sqz_import_gone CASCADE")
        .await
        .unwrap();
}

/// A file of thousands of rows goes in chunk by chunk: a chunk with a bad
/// row is tried again row by row, the others in one statement each; the
/// rejected are told as runs of the file. Stopping part way writes
/// nothing.
#[tokio::test]
async fn large_imports_go_in_chunks_and_can_be_stopped() {
    use sequelizer_pg::import::{Column, Imported, Plan, Progress};
    use std::fmt::Write as _;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_import_big CASCADE; CREATE SCHEMA sqz_import_big;
         CREATE TABLE sqz_import_big.readings (n int PRIMARY KEY, v int CHECK (v >= 0));",
    )
    .await
    .unwrap();
    // 5,000 rows; rows 10, 2,500 to 2,502 and the last are negative.
    let bad = |n: u32| n == 10 || (2500..=2502).contains(&n) || n == 5000;
    let file = (1..=5000_u32).fold(String::from("n,v\n"), |mut out, n| {
        let v = if bad(n) { -1 } else { 1 };
        writeln!(out, "{n},{v}").unwrap();
        out
    });
    let columns = [
        Column {
            file: 0,
            name: "n",
            type_name: "integer",
        },
        Column {
            file: 1,
            name: "v",
            type_name: "integer",
        },
    ];
    let plan = Plan {
        schema: "sqz_import_big",
        table: "readings",
        columns: &columns,
        create: false,
        key: &["n"],
    };
    let mut server = server().await;
    let mut heard = Vec::new();
    let mut source = Batches(batches(file.as_bytes(), 700).unwrap().into_iter());
    let Imported::Done(done) = server
        .import(
            &plan,
            &mut source,
            &mut |p| {
                heard.push(p);
                true
            },
            false,
        )
        .await
        .unwrap()
    else {
        panic!("no transaction is open");
    };
    assert_eq!(
        (done.inserted, done.failed),
        (4995, 5),
        "{:?}",
        done.rejected.first()
    );
    // Lines count from the header: row n is on line n + 1.
    assert_eq!(done.runs, [(11, 11), (2501, 2503), (5001, 5001)]);
    assert!(done.rejects(2502) && !done.rejects(2504));
    assert_eq!(heard.first(), Some(&Progress::Sent(700)));
    assert_eq!(
        heard.last(),
        Some(&Progress::Tried {
            done: 5000,
            of: 5000
        })
    );

    // Told to stop as the rows are being tried: rolled back.
    let mut source = Batches(batches(file.as_bytes(), 700).unwrap().into_iter());
    let stopped = server
        .import(
            &plan,
            &mut source,
            &mut |p| !matches!(p, Progress::Tried { .. }),
            true,
        )
        .await
        .unwrap();
    assert_eq!(stopped, Imported::Stopped);
    let count: i64 = db
        .query_one("SELECT count(*) FROM sqz_import_big.readings", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    // The connection is ready for the next.
    assert!(server.run("SELECT 1", 1).await.is_ok());
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_import_big CASCADE")
        .await
        .unwrap();
}

/// The grid reads each value cut on the server to what it keeps: a large
/// value never crosses whole, yet is marked cut; every other value reads
/// as its type writes it (a cast to text would change some), and NULL
/// stays NULL.
#[tokio::test]
async fn grid_pages_cut_large_values_on_the_server_and_keep_the_rest() {
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_cut CASCADE; CREATE SCHEMA sqz_cut;
         CREATE TABLE sqz_cut.docs (id int PRIMARY KEY, body text, flag boolean, addr inet,
             code char(5), tags int[], doc jsonb, at timestamptz);
         INSERT INTO sqz_cut.docs VALUES
           (1, repeat('é', 300000), true, '10.0.0.1', 'ab', '{1,2}', '{\"a\": 1}',
            '2027-03-01 10:00+00'),
           (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL);",
    )
    .await
    .unwrap();
    let mut server = server().await;
    server.run("SET TimeZone = 'UTC'", 1).await.unwrap();
    let table = server.table("sqz_cut", "docs").await.unwrap().unwrap();
    let key = table.key.unwrap();
    let names: Vec<Box<str>> = ["id", "body", "flag", "addr", "code", "tags", "doc", "at"]
        .into_iter()
        .map(Box::from)
        .collect();
    let query = TableQuery {
        schema: "sqz_cut",
        table: "docs",
        key: &key,
        filters: &[],
        columns: Some(&names),
        members: &[],
        order: None,
    };
    let open = server.open_table_rows(&query, 10).await.unwrap();
    // The columns keep their own types.
    let types: Vec<&str> = open.columns.iter().map(|c| &*c.type_name).collect();
    assert_eq!(
        types,
        [
            "int4",
            "text",
            "bool",
            "inet",
            "bpchar",
            "_int4",
            "jsonb",
            "timestamptz"
        ]
    );
    let row = |r: usize| -> Vec<Option<(String, bool)>> {
        (0..8)
            .map(|c| match open.first.cell(r, c) {
                Some(Cell::Text { text, cut }) => Some((text.to_owned(), cut)),
                _ => None,
            })
            .collect()
    };
    let first = row(0);
    let (body, cut) = first.get(1).cloned().flatten().unwrap();
    assert!(
        cut && body.len() <= 4096 && body.starts_with("éé"),
        "{}",
        body.len()
    );
    let rest: Vec<_> = first.iter().skip(2).cloned().collect();
    assert_eq!(
        rest,
        [
            Some(("t".to_owned(), false)),
            Some(("10.0.0.1".to_owned(), false)),
            Some(("ab   ".to_owned(), false)),
            Some(("{1,2}".to_owned(), false)),
            Some(("{\"a\": 1}".to_owned(), false)),
            Some(("2027-03-01 10:00:00+00".to_owned(), false)),
        ]
    );
    assert!(row(1).iter().skip(1).all(Option::is_none));
    // Later pages are cut the same way.
    let page = server
        .table_page(&query, Some(&["0".into()]), 0, 0, 1, 8)
        .await
        .unwrap();
    assert!(matches!(
        page.cell(0, 1),
        Some(Cell::Text { cut: true, .. })
    ));
    drop(server);
    db.batch_execute("DROP SCHEMA sqz_cut CASCADE")
        .await
        .unwrap();
}

#[tokio::test]
async fn knows_when_the_persons_transaction_is_open_or_failed() {
    let mut server = server().await;
    assert_eq!(server.transaction(), Transaction::Idle);
    server.run("BEGIN", 10).await.unwrap();
    assert_eq!(server.transaction(), Transaction::Open);
    // A query read through our cursor keeps their transaction as it was.
    server.run("SELECT 1", 10).await.unwrap();
    server.close_rows().await.unwrap();
    assert_eq!(server.transaction(), Transaction::Open);
    // A query that fails through the cursor rolls back to our savepoint.
    assert!(server.run("SELECT 1 / 0", 10).await.is_err());
    assert_eq!(server.transaction(), Transaction::Open);
    // A statement of theirs that fails fails their transaction.
    assert!(server.run("SET search_path = 1 / 0", 10).await.is_err());
    assert!(server.run("LOCK TABLE no_such_table", 10).await.is_err());
    assert_eq!(server.transaction(), Transaction::Failed);
    // Queries are refused until it ends, and that is still known.
    assert!(server.run("SELECT 1", 10).await.is_err());
    assert_eq!(server.transaction(), Transaction::Failed);
    server.run("ROLLBACK", 10).await.unwrap();
    assert_eq!(server.transaction(), Transaction::Idle);
    // COMMIT of a failed one is taken by the server, which rolls it back.
    server.run("BEGIN", 10).await.unwrap();
    assert!(server.run("LOCK TABLE no_such_table", 10).await.is_err());
    let committed = server.run("COMMIT", 10).await;
    assert!(matches!(committed, Err(Error::RolledBack)), "{committed:?}");
    assert_eq!(server.transaction(), Transaction::Idle);
    // Outside a transaction, a failure leaves nothing open.
    assert!(server.run("LOCK TABLE no_such_table", 10).await.is_err());
    assert_eq!(server.transaction(), Transaction::Idle);
}

#[tokio::test]
async fn explains_without_running_and_runs_only_to_roll_back() {
    use sequelizer_engine::plan::Explain;
    use sequelizer_engine::plan::PlanKind;
    let admin = admin().await;
    admin
        .batch_execute(
            "DROP SCHEMA IF EXISTS sqz_explain CASCADE; CREATE SCHEMA sqz_explain;
             CREATE TABLE sqz_explain.t (id int PRIMARY KEY, v text);
             INSERT INTO sqz_explain.t SELECT g, 'x' FROM generate_series(1, 1000) g;
             ANALYZE sqz_explain.t;",
        )
        .await
        .unwrap();
    let mut server = server().await;
    let count = || async {
        let row = admin
            .query_one("SELECT count(*) FROM sqz_explain.t", &[])
            .await
            .unwrap();
        row.get::<_, i64>(0)
    };

    // A plan alone: estimates, nothing run.
    let plan = server
        .explain("SELECT * FROM sqz_explain.t WHERE id = 5", Explain::Plan)
        .await
        .unwrap();
    assert_eq!(plan.kind, PlanKind::Estimated);
    assert!(!plan.writes);
    assert!(plan.steps[0].actual.is_none());
    assert!(plan.steps.iter().any(|s| {
        s.target
            .as_deref()
            .is_some_and(|t| t.contains("sqz_explain") || t.contains("on t"))
    }));

    // Run: actual numbers, and a write leaves nothing behind.
    let plan = server
        .explain("DELETE FROM sqz_explain.t WHERE id <= 10", Explain::Run)
        .await
        .unwrap();
    assert_eq!(plan.kind, PlanKind::Analyzed);
    assert!(plan.writes);
    assert!(plan.execution_ms.is_some());
    assert!(plan.steps[0].actual.is_some());
    assert_eq!(count().await, 1000);

    // Inside the person's transaction: their transaction survives it.
    server.run("BEGIN", 10).await.unwrap();
    server
        .run("INSERT INTO sqz_explain.t VALUES (5000, 'mine')", 10)
        .await
        .unwrap();
    server
        .explain("DELETE FROM sqz_explain.t", Explain::Run)
        .await
        .unwrap();
    assert_eq!(server.transaction(), Transaction::Open);
    // A statement that fails to plan, or to run, leaves it open, not failed.
    assert!(
        server
            .explain("SELECT * FROM sqz_explain.missing", Explain::Plan)
            .await
            .is_err()
    );
    assert!(server.explain("SELECT 1 / 0", Explain::Run).await.is_err());
    assert_eq!(server.transaction(), Transaction::Open);
    server.run("COMMIT", 10).await.unwrap();
    assert_eq!(count().await, 1001);

    // Two statements are refused before anything runs.
    assert!(
        server
            .explain("SELECT 1; DELETE FROM sqz_explain.t", Explain::Run)
            .await
            .is_err()
    );
    assert_eq!(count().await, 1001);

    // Parameters: a generic plan on 16+, never run; refused before that.
    let parameterised = server
        .explain("DELETE FROM sqz_explain.t WHERE id = $1", Explain::Run)
        .await;
    if server.capabilities().generic_plan {
        let plan = parameterised.unwrap();
        assert_eq!(plan.kind, PlanKind::Generic);
        assert!(plan.steps[0].actual.is_none());
    } else {
        assert!(matches!(parameterised, Err(Error::Parameters(1))));
    }
    assert_eq!(count().await, 1001);
    admin
        .batch_execute("DROP SCHEMA sqz_explain CASCADE")
        .await
        .unwrap();
}

/// The overview reads what a database holds without failing on what the
/// login may not see, the statement statistics' state, or the person's
/// transaction; a profile reads only `pg_stats`.
#[tokio::test]
async fn the_overview_and_a_profile_read_statistics_only() {
    use sequelizer_engine::overview::{Busy, Standby};
    let admin = admin().await;
    // One at a time: a database is never made or dropped in a transaction.
    for sql in [
        "DROP DATABASE IF EXISTS sqz_overview WITH (FORCE)",
        "DROP ROLE IF EXISTS sqz_overview_ro",
        "CREATE ROLE sqz_overview_ro LOGIN PASSWORD 'sqz'",
        "CREATE DATABASE sqz_overview",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
    let db = admin_of("sqz_overview").await;
    db.batch_execute(
        "CREATE SCHEMA shop;
         CREATE TABLE shop.orders (id int PRIMARY KEY, status text NOT NULL, cents int,
                                   placed timestamptz, note text);
         INSERT INTO shop.orders
           SELECT g, (ARRAY['paid', 'paid', 'pending', 'canceled'])[1 + g % 4], g * 10,
                  timestamptz '2026-01-01' + g * interval '1 hour',
                  CASE WHEN g % 2 = 0 THEN 'note ' || g END
           FROM generate_series(1, 2000) g;
         CREATE INDEX orders_cents_idx ON shop.orders (cents);
         CREATE TABLE shop.events (at date NOT NULL, kind text) PARTITION BY RANGE (at);
         CREATE TABLE shop.events_2025 PARTITION OF shop.events
           FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
         CREATE TABLE shop.events_2026 PARTITION OF shop.events
           FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
         INSERT INTO shop.events SELECT date '2025-06-01' + g, 'k' FROM generate_series(1, 400) g;
         ANALYZE shop.orders; ANALYZE shop.events;
         GRANT USAGE ON SCHEMA shop TO sqz_overview_ro;
         GRANT SELECT (status) ON shop.orders TO sqz_overview_ro;",
    )
    .await
    .unwrap();
    // Installed, but not loaded at server start: unreadable, not a failure.
    let installed = db
        .batch_execute("CREATE EXTENSION IF NOT EXISTS pg_stat_statements")
        .await
        .is_ok();

    let mut server = Server::connect(&options_for("sqz_overview")).await.unwrap();
    let overview = server.overview().await.unwrap();
    assert_eq!(&*overview.database, "sqz_overview");
    assert_eq!(&*overview.user, "postgres");
    assert!(overview.bytes > 0);
    assert_eq!(overview.tables, 2, "a partitioned table counts once");
    assert_eq!(overview.schemas, 1);
    assert_eq!(&*overview.by_schema[0].name, "shop");
    let names: Vec<&str> = overview.largest.iter().map(|t| &*t.name).collect();
    assert!(
        names.contains(&"orders") && names.contains(&"events"),
        "{names:?}"
    );
    assert!(
        !names.contains(&"events_2025"),
        "partitions are their table's"
    );
    let events = overview
        .largest
        .iter()
        .find(|t| &*t.name == "events")
        .unwrap();
    assert!(events.bytes > 0);
    assert_eq!(events.rows, Some(400));
    assert!(overview.sessions.total >= 1 && overview.sessions.max >= overview.sessions.total);
    assert!(overview.sessions.idle_in_transaction.is_some());
    assert!(overview.blocking.is_some());
    assert!(overview.oldest_xid.is_some_and(|x| x.freeze_max_age > 0));
    assert!(overview.next_xid.is_some());
    assert!(
        overview
            .cache
            .as_ref()
            .is_some_and(|c| !c.buffers.is_empty())
    );
    assert_eq!(overview.standby, Standby::Alone);
    if installed {
        assert!(
            matches!(overview.busy, Busy::Unreadable(_) | Busy::Measured { .. }),
            "{:?}",
            overview.busy
        );
    } else {
        assert_eq!(overview.busy, Busy::NotInstalled);
    }

    first_sight(&server, &db).await;
    reads_inside_a_transaction(&mut server).await;
    sees_who_blocks(&server).await;
    profiles_read_statistics(&server).await;

    a_limited_login_sees_less().await;

    drop((server, db));
    for sql in [
        "DROP DATABASE sqz_overview WITH (FORCE)",
        "DROP ROLE sqz_overview_ro",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
}

/// A database at first sight: one statement, a partitioned table as one,
/// the most used first, and nothing to allow a login that reads it all.
#[cfg(test)]
async fn first_sight(server: &Server, db: &tokio_postgres::Client) {
    // Two scans of orders since the statistics began; the partitions none.
    db.batch_execute("SELECT count(*) FROM shop.orders; SELECT count(*) FROM shop.orders")
        .await
        .unwrap();
    let arrival = server.arrival().await.unwrap();
    assert!(arrival.bytes > 0);
    assert_eq!((arrival.tables, arrival.readable), (2, 2));
    let names: Vec<&str> = arrival.listed.iter().map(|t| &*t.name).collect();
    assert_eq!(names.len(), 2, "a partitioned table counts once: {names:?}");
    assert!(names.contains(&"orders") && names.contains(&"events"));
    assert!(arrival.listed.iter().all(|t| t.bytes > 0 && t.readable));
    // The statistics arrive a moment after the scans, so only their order
    // is certain.
    let reads: Vec<u64> = arrival.listed.iter().map(|t| t.reads).collect();
    assert!(reads.is_sorted_by(|a, b| a >= b), "{reads:?}");
    assert_eq!(arrival.allow, None);
    assert_eq!(arrival.elsewhere, []);
    // A table never analysed has no row count, rather than none.
    db.batch_execute("CREATE TABLE public.first_sight (id int)")
        .await
        .unwrap();
    let arrival = server.arrival().await.unwrap();
    let new = arrival.listed.iter().find(|t| &*t.name == "first_sight");
    assert_eq!(new.map(|t| t.rows), Some(None));
    db.batch_execute("DROP TABLE public.first_sight")
        .await
        .unwrap();
}

/// More tables than a person reads through come with the schemas they are
/// in, those the login may open first; fewer come without.
#[tokio::test]
async fn many_tables_come_by_schema() {
    let admin = admin_of("postgres").await;
    for sql in [
        "DROP DATABASE IF EXISTS sqz_many_tables WITH (FORCE)",
        "DROP ROLE IF EXISTS sqz_many_ro",
        "CREATE DATABASE sqz_many_tables",
        "CREATE ROLE sqz_many_ro LOGIN PASSWORD 'sqz'",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
    let db = admin_of("sqz_many_tables").await;
    db.batch_execute(
        "CREATE SCHEMA big; CREATE SCHEMA small; CREATE SCHEMA hollow;
         GRANT USAGE ON SCHEMA small TO sqz_many_ro;
         CREATE TABLE small.one AS SELECT 1 AS id; ANALYZE small.one;
         CREATE TABLE small.two (id int);
         GRANT SELECT ON small.one TO sqz_many_ro;
         DO $$ BEGIN FOR i IN 1..498 LOOP
           EXECUTE format('CREATE TABLE big.t%s (id int PRIMARY KEY)', i);
         END LOOP; END $$",
    )
    .await
    .unwrap();
    let as_login = |login: &'static str| async move {
        let options = sequelizer_pg::ConnectOptions::new("127.0.0.1", login, "sqz_many_tables")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off);
        Server::connect(&options).await.unwrap()
    };
    let server = as_login("postgres").await;
    let arrival = server.arrival().await.unwrap();
    assert_eq!(arrival.tables, 500);
    assert_eq!(arrival.schemas, [], "a list still does");
    db.batch_execute("CREATE TABLE big.last (id int)")
        .await
        .unwrap();
    let held = |arrival: &sequelizer_engine::arrival::Arrival| -> Vec<(String, u64, u64)> {
        let schemas = arrival.schemas.iter();
        schemas
            .map(|s| (s.name.to_string(), s.tables, s.readable))
            .collect()
    };
    let arrival = server.arrival().await.unwrap();
    let mut all = held(&arrival);
    all.sort();
    assert_eq!(
        all,
        [("big".to_owned(), 499, 499), ("small".to_owned(), 2, 2)],
        "one with no table isn't said"
    );
    assert_eq!(arrival.schemas_in_all, 2);
    let big = arrival.schemas.iter().find(|s| &*s.name == "big").unwrap();
    assert!(big.reads < 498, "the scans that made its keys don't add up");
    assert_eq!(arrival.listed.len(), 30);

    let limited = as_login("sqz_many_ro").await;
    let arrival = limited.arrival().await.unwrap();
    assert_eq!(
        held(&arrival),
        [("small".to_owned(), 2, 1), ("big".to_owned(), 499, 0)]
    );
    let small = arrival.schemas.first().unwrap();
    assert_eq!(small.rows, None, "one of its tables was never analysed");
    drop((server, limited, db));
    for sql in [
        "DROP DATABASE sqz_many_tables WITH (FORCE)",
        "DROP ROLE sqz_many_ro",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
}

/// A partitioned table has the rows of its partitions that were counted, as
/// the list of tables has it: one nobody counted doesn't hide the others.
#[tokio::test]
async fn a_partitioned_table_arrives_with_its_rows() {
    let admin = admin_of("postgres").await;
    for sql in [
        "DROP DATABASE IF EXISTS sqz_split_rows WITH (FORCE)",
        "CREATE DATABASE sqz_split_rows",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
    let db = admin_of("sqz_split_rows").await;
    db.batch_execute(
        "CREATE TABLE views (id int) PARTITION BY RANGE (id);
         CREATE TABLE views_a PARTITION OF views FOR VALUES FROM (0) TO (10);
         CREATE TABLE views_b PARTITION OF views FOR VALUES FROM (10) TO (20);
         INSERT INTO views SELECT generate_series(0, 6);
         ANALYZE views_a;
         CREATE TABLE fresh (id int);",
    )
    .await
    .unwrap();
    let options = sequelizer_pg::ConnectOptions::new("127.0.0.1", "postgres", "sqz_split_rows")
        .with_port(setup::port())
        .with_password("sqz")
        .with_tls(Tls::Off);
    let server = Server::connect(&options).await.unwrap();
    let arrival = server.arrival().await.unwrap();
    let rows = |name: &str| {
        arrival
            .listed
            .iter()
            .find(|t| &*t.name == name)
            .map(|t| t.rows)
    };
    assert_eq!(rows("views"), Some(Some(7)));
    assert_eq!(rows("fresh"), Some(None), "never counted");
    drop((server, db));
    admin
        .batch_execute("DROP DATABASE sqz_split_rows WITH (FORCE)")
        .await
        .unwrap();
}

/// With no table, the server's other databases are named: the wrong one
/// was probably opened.
#[tokio::test]
async fn a_database_with_no_tables_names_the_others() {
    let admin = admin_of("postgres").await;
    for sql in [
        "DROP DATABASE IF EXISTS sqz_no_tables WITH (FORCE)",
        "CREATE DATABASE sqz_no_tables",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
    let server = Server::connect(
        &sequelizer_pg::ConnectOptions::new("127.0.0.1", "postgres", "sqz_no_tables")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off),
    )
    .await
    .unwrap();
    let arrival = server.arrival().await.unwrap();
    assert_eq!((arrival.tables, arrival.readable), (0, 0));
    assert_eq!(arrival.listed, []);
    assert_eq!(arrival.allow, None);
    let others: Vec<&str> = arrival.elsewhere.iter().map(|d| &*d.name).collect();
    assert!(others.contains(&"postgres"), "{others:?}");
    assert!(!others.contains(&"sqz_no_tables") && !others.contains(&"template1"));
    drop(server);
    admin
        .batch_execute("DROP DATABASE sqz_no_tables WITH (FORCE)")
        .await
        .unwrap();
}

/// Inside the person's transaction, the transaction survives it.
#[cfg(test)]
async fn reads_inside_a_transaction(server: &mut Server) {
    server.run("BEGIN", 10).await.unwrap();
    server
        .run("CREATE TABLE shop.mine (id int)", 10)
        .await
        .unwrap();
    server.overview().await.unwrap();
    server.profile("shop", "orders").await.unwrap();
    server
        .run("INSERT INTO shop.mine VALUES (1)", 10)
        .await
        .unwrap();
    server.run("ROLLBACK", 10).await.unwrap();
}

/// A login that may read one column, and not others' sessions.
#[cfg(test)]
async fn a_limited_login_sees_less() {
    let limited = Server::connect(
        &sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_overview_ro", "sqz_overview")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off),
    )
    .await
    .unwrap();
    let overview = limited.overview().await.unwrap();
    assert_eq!(overview.sessions.idle_in_transaction, None);
    assert_eq!(overview.blocking, None);
    let profile = limited.profile("shop", "orders").await.unwrap();
    let names: Vec<&str> = profile.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["status"]);
    // One column of orders is enough to open it; events is named, last,
    // with what would allow it.
    let arrival = limited.arrival().await.unwrap();
    assert_eq!((arrival.tables, arrival.readable), (2, 1));
    let listed: Vec<(&str, bool)> = arrival
        .listed
        .iter()
        .map(|t| (&*t.name, t.readable))
        .collect();
    assert_eq!(listed, [("orders", true), ("events", false)]);
    assert_eq!(
        arrival.allow.as_deref(),
        Some(
            "GRANT USAGE ON SCHEMA \"shop\" TO \"sqz_overview_ro\";\n\
             GRANT SELECT ON ALL TABLES IN SCHEMA \"shop\" TO \"sqz_overview_ro\";"
        )
    );
}

/// A session others wait on shows in the overview, which never waits on
/// the lock itself.
#[cfg(test)]
async fn sees_who_blocks(server: &Server) {
    // A session others wait on.
    let calm = server.trouble(Duration::ZERO).await.unwrap();
    assert_eq!((calm.waiting, calm.waited), (0, 0));
    assert!(calm.connections > 0 && calm.connections <= calm.allowed);
    let holder = admin_of("sqz_overview").await;
    holder
        .batch_execute("BEGIN; LOCK TABLE shop.orders IN ACCESS EXCLUSIVE MODE;")
        .await
        .unwrap();
    let waiter = admin_of("sqz_overview").await;
    let waiting = tokio::spawn(async move {
        waiter
            .batch_execute("SELECT count(*) FROM shop.orders")
            .await
            .ok();
    });
    // A plain login sees that someone waits, though not who or on what.
    let limited = Server::connect(
        &sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_overview_ro", "sqz_overview")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off),
    )
    .await
    .unwrap();
    let mut waits = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waits = limited.trouble(Duration::ZERO).await.unwrap().waiting;
        if waits > 0 {
            break;
        }
    }
    assert_eq!(waits, 1);
    // Not for long enough to be worth saying.
    let brief = limited.trouble(Duration::from_mins(10)).await.unwrap();
    assert_eq!(brief.waiting, 0);
    let mut seen = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Never waits behind the lock: the locked table's size is the
        // catalog's estimate meanwhile.
        let overview = tokio::time::timeout(Duration::from_secs(5), server.overview())
            .await
            .expect("the overview doesn't wait on a locked table")
            .unwrap();
        let orders = overview
            .largest
            .iter()
            .find(|t| &*t.name == "orders")
            .unwrap();
        assert!(orders.locked);
        assert!(orders.bytes > 0);
        if let Some(blocker) = overview.blocking.unwrap_or_default().into_iter().next() {
            seen = Some(blocker);
            break;
        }
    }
    let blocker = seen.expect("the waiting session is seen");
    assert_eq!(blocker.waiting, 1);
    assert_eq!(&*blocker.state, "idle in transaction");
    holder.batch_execute("ROLLBACK").await.unwrap();
    waiting.await.unwrap();
}

/// A profile: commonest values, numbers, times, and text's ends.
#[cfg(test)]
async fn profiles_read_statistics(server: &Server) {
    use sequelizer_engine::profile::Spread;

    // A profile: commonest values, numbers, times, and text's ends.
    let profile = server.profile("shop", "orders").await.unwrap();
    let column = |name: &str| profile.columns.iter().find(|c| &*c.name == name).unwrap();
    let status = column("status");
    assert_eq!(status.common.len(), 3);
    assert_eq!(&*status.common[0].0, "paid");
    assert!((status.common_share() - 1.0).abs() < 0.01);
    assert!(matches!(&column("cents").spread, Spread::Numbers(b) if b.len() > 10));
    assert!(matches!(&column("placed").spread, Spread::Times(b) if b.len() > 10));
    assert!(matches!(&column("note").spread, Spread::Ordered { .. }));
    assert!((column("note").null_fraction - 0.5).abs() < 0.05);
    assert_eq!(column("id").width, 4);
    // A partitioned table's statistics are its partitions' together.
    let events = server.profile("shop", "events").await.unwrap();
    assert!(matches!(&events.columns[0].spread, Spread::Times(b) if !b.is_empty()));
    let missing = server.profile("shop", "missing").await.unwrap();
    assert!(missing.columns.is_empty(), "{:?}", missing.columns);
}

/// The statuses of `sqz_drafted`, in id order.
#[cfg(test)]
async fn drafted_status(db: &tokio_postgres::Client) -> String {
    db.query_one(
        "SELECT string_agg(status, ',' ORDER BY id) FROM public.sqz_drafted",
        &[],
    )
    .await
    .unwrap()
    .get(0)
}

#[tokio::test]
async fn a_drafted_write_runs_only_as_rows_and_only_at_draft_writes() {
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS public.sqz_drafted;
         DROP TABLE IF EXISTS public.sqz_drafted_made;
         DROP FUNCTION IF EXISTS public.sqz_drafted_fn();
         CREATE TABLE public.sqz_drafted (id int PRIMARY KEY, status text);
         INSERT INTO public.sqz_drafted VALUES (1, 'paid'), (2, 'paid');
         CREATE FUNCTION public.sqz_drafted_fn() RETURNS text LANGUAGE plpgsql
           AS $$ BEGIN EXECUTE 'CREATE TABLE public.sqz_drafted_made ()'; RETURN 'x'; END $$;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let update = "UPDATE public.sqz_drafted SET status = 'refunded' WHERE id = 1;";

    // Below draft-writes, nothing, not even a plan.
    for access in [AiAccess::SuggestOnly, AiAccess::Read] {
        assert!(matches!(
            server.check_write(update, access).await,
            Err(Error::Refused(Refused::WritesNotAllowed))
        ));
    }

    let access = AiAccess::DraftWrites;
    let write = server.check_write(update, access).await.unwrap();
    assert_eq!(
        (&*write.operation, &*write.table),
        ("Update", "public.sqz_drafted")
    );
    let tried = server
        .try_write(update, access, Limits::default())
        .await
        .unwrap();
    assert_eq!(tried.rows, 1);
    assert_eq!(
        drafted_status(&db).await,
        "paid,paid",
        "a trial run is rolled back"
    );

    for refused in [
        "DROP TABLE public.sqz_drafted",
        "ALTER TABLE public.sqz_drafted ADD COLUMN x int",
        "TRUNCATE public.sqz_drafted",
        "VACUUM public.sqz_drafted",
        "GRANT SELECT ON public.sqz_drafted TO PUBLIC",
        "SELECT * FROM public.sqz_drafted",
        "CREATE TABLE public.sqz_drafted_made AS SELECT 1",
        "UPDATE public.sqz_drafted SET status = 'x'; DROP TABLE public.sqz_drafted",
        "WITH d AS (DELETE FROM public.sqz_drafted RETURNING *) SELECT * FROM d",
        "UPDATE public.sqz_drafted SET status = public.sqz_drafted_fn()",
        "UPDATE public.sqz_drafted SET status = pg_terminate_backend(0)::text",
    ] {
        let tried = server
            .approved_write(refused, access, Limits::default(), None)
            .await;
        assert!(tried.is_err(), "ran: {refused}");
    }
    let made = db
        .query_one("SELECT to_regclass('public.sqz_drafted_made') IS NULL", &[])
        .await
        .unwrap();
    assert!(made.get::<_, bool>(0), "no table was made");
    assert_eq!(drafted_status(&db).await, "paid,paid");

    // Not inside the person's own transaction.
    server.run("BEGIN", 10).await.unwrap();
    assert!(matches!(
        server
            .approved_write(update, access, Limits::default(), None)
            .await,
        Err(Error::Refused(Refused::InTransaction))
    ));
    server.run("ROLLBACK", 10).await.unwrap();

    let committed = server
        .approved_write(update, access, Limits::default(), Some(1))
        .await
        .unwrap();
    assert_eq!(committed.rows, 1);
    assert_eq!(drafted_status(&db).await, "refunded,paid");

    // A lock held elsewhere stops it at the lock timeout, not forever.
    let holder = admin().await;
    holder
        .batch_execute("BEGIN; LOCK TABLE public.sqz_drafted IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();
    let limits = Limits {
        lock_timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    assert!(
        server
            .approved_write("DELETE FROM public.sqz_drafted", access, limits, None)
            .await
            .is_err()
    );
    holder.batch_execute("ROLLBACK").await.unwrap();
    assert_eq!(drafted_status(&db).await, "refunded,paid");
    db.batch_execute("DROP TABLE public.sqz_drafted; DROP FUNCTION public.sqz_drafted_fn();")
        .await
        .unwrap();
}

/// An approved write held to its trial: one that would change another
/// number of rows than the trial did is rolled back and refused.
#[tokio::test]
async fn an_approved_write_whose_rows_moved_since_its_trial_is_refused() {
    let db = admin().await;
    db.batch_execute(
        "DROP TABLE IF EXISTS public.sqz_drafted_moved;
         CREATE TABLE public.sqz_drafted_moved (id int PRIMARY KEY, status text);
         INSERT INTO public.sqz_drafted_moved VALUES (1, 'paid'), (2, 'paid');",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let (access, limits) = (AiAccess::DraftWrites, Limits::default());
    let update = "UPDATE public.sqz_drafted_moved SET status = 'refunded' WHERE status = 'paid'";
    let tried = server.try_write(update, access, limits).await.unwrap();
    assert_eq!(tried.rows, 2);
    db.batch_execute("UPDATE public.sqz_drafted_moved SET status = 'shipped' WHERE id = 2")
        .await
        .unwrap();
    assert!(matches!(
        server.approved_write(update, access, limits, Some(2)).await,
        Err(Error::Refused(Refused::RowsMoved { tried: 2, now: 1 }))
    ));
    let kept: String = db
        .query_one(
            "SELECT string_agg(status, ',' ORDER BY id) FROM public.sqz_drafted_moved",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(kept, "paid,shipped");
    // Without a trial, nothing to hold it to.
    let ran = server
        .approved_write(update, access, limits, None)
        .await
        .unwrap();
    assert_eq!(ran.rows, 1);
    db.batch_execute("DROP TABLE public.sqz_drafted_moved")
        .await
        .unwrap();
}

#[tokio::test]
async fn a_timed_plan_runs_read_only_and_keeps_the_personal_checks() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_timed CASCADE;
         CREATE SCHEMA sqz_timed;
         CREATE TABLE sqz_timed.people (id int PRIMARY KEY, email text);
         COMMENT ON COLUMN sqz_timed.people.email IS '[pii] their address';
         INSERT INTO sqz_timed.people SELECT g, 'p' || g || '@x' FROM generate_series(1, 50) g;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    let plan = ai
        .explain_analyze("SELECT count(*) FROM sqz_timed.people", Personal::Never)
        .await
        .unwrap();
    assert!(
        plan.iter().any(|line| line.contains("actual time")),
        "{plan:?}"
    );
    // Timing a filter on a personal column would tell its values.
    assert!(matches!(
        ai.explain_analyze(
            "SELECT count(*) FROM sqz_timed.people WHERE email LIKE 'p1%'",
            Personal::Never
        )
        .await,
        Err(Error::Refused(Refused::Condition(_)))
    ));
    // Still read-only: a write in disguise is refused by the server.
    assert!(
        ai.explain_analyze(
            "WITH d AS (DELETE FROM sqz_timed.people RETURNING 1) SELECT count(*) FROM d",
            Personal::Sent
        )
        .await
        .is_err()
    );
    let left = db
        .query_one("SELECT count(*) FROM sqz_timed.people", &[])
        .await
        .unwrap();
    assert_eq!(left.get::<_, i64>(0), 50);
    db.batch_execute("DROP SCHEMA sqz_timed CASCADE")
        .await
        .unwrap();
}

/// Polls `activity` until `ready` says so, for up to five seconds.
#[cfg(test)]
async fn activity_until(
    server: &Server,
    ready: impl Fn(&sequelizer_engine::sessions::Activity) -> bool,
) -> sequelizer_engine::sessions::Activity {
    for _ in 0..50 {
        let activity = server.now().await.unwrap().activity;
        if ready(&activity) {
            return activity;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the sessions never reached the state the test waits for");
}

/// A login without `pg_read_all_stats` sees the sessions but not what
/// they run.
#[cfg(test)]
async fn a_plain_login_sees_the_holder_hidden(holder_pid: i32) {
    use sequelizer_engine::sessions::State;

    let nobody = Server::connect(
        &sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_admin_nobody", "postgres")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off),
    )
    .await
    .unwrap();
    let limited = nobody.now().await.unwrap().activity;
    assert!(!limited.sees_all);
    // A background worker with a login (the logical replication
    // launcher) has no database: it isn't taken for a hidden client.
    let workers: Vec<i32> = admin()
        .await
        .query(
            "SELECT pid FROM pg_stat_activity WHERE backend_type <> 'client backend'",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(limited.sessions.iter().all(|s| !workers.contains(&s.pid)));
    let hidden = limited.session(holder_pid).unwrap();
    assert_eq!(hidden.state, State::Hidden);
    assert_eq!(hidden.query, None);
}

#[tokio::test]
async fn an_idle_transaction_holding_a_lock_heads_its_waiters_until_it_ends() {
    use sequelizer_engine::sessions::State;

    let setup = admin().await;
    setup
        .batch_execute(
            "DROP TABLE IF EXISTS sqz_admin_lock;
             CREATE TABLE sqz_admin_lock (id int PRIMARY KEY, status text);
             INSERT INTO sqz_admin_lock VALUES (1, 'new');
             DROP ROLE IF EXISTS sqz_admin_nobody;
             CREATE ROLE sqz_admin_nobody LOGIN PASSWORD 'sqz';",
        )
        .await
        .unwrap();
    // A dashboard leaves its transaction open after an UPDATE.
    let holder = admin().await;
    let holder_pid: i32 = holder
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    holder
        .batch_execute(
            "SET application_name = 'sqz_dashboard';
             BEGIN; UPDATE sqz_admin_lock SET status = 'on_hold' WHERE id = 1;",
        )
        .await
        .unwrap();
    // Checkout waits on the same row.
    let waiter = admin().await;
    waiter
        .batch_execute("SET application_name = 'sqz_checkout'")
        .await
        .unwrap();
    let waiter_pid: i32 = waiter
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let waiting = tokio::spawn(async move {
        waiter
            .execute(
                "UPDATE sqz_admin_lock SET status = 'paid' WHERE id = 1",
                &[],
            )
            .await
    });

    let server = server().await;
    let activity = activity_until(&server, |activity| {
        activity
            .session(waiter_pid)
            .is_some_and(|session| session.blocked_by.contains(&holder_pid))
    })
    .await;
    assert!(activity.sees_all);
    assert!(activity.max >= activity.total && activity.total >= 2);
    let held = activity.session(holder_pid).unwrap();
    assert_eq!(held.state, State::IdleInTransaction);
    assert_eq!(&*held.application, "sqz_dashboard");
    assert!(
        held.query.as_deref().unwrap().contains("on_hold"),
        "{held:?}"
    );
    assert!(held.transaction_for.is_some());
    let waits = activity.session(waiter_pid).unwrap();
    assert_eq!(waits.state, State::Active);
    assert!(waits.waiting.as_deref().unwrap().starts_with("Lock"));
    let chain = activity
        .chains()
        .into_iter()
        .find(|chain| chain.head == holder_pid)
        .unwrap();
    assert_eq!(chain.waiters, vec![(waiter_pid, 1)]);

    // Told by the table, and only once the wait is long enough.
    let long = Duration::from_secs(3_600);
    let table = [("public", "sqz_admin_lock")];
    assert_eq!(server.held(&table, long).await.unwrap(), None);
    let other = [("pg_catalog", "pg_class")];
    assert_eq!(server.held(&other, Duration::ZERO).await.unwrap(), None);
    let told = server.held(&table, Duration::ZERO).await.unwrap().unwrap();
    assert_eq!((told.by, told.open, told.waiting), (holder_pid, true, 1));
    assert_eq!(&*told.table, "sqz_admin_lock");

    a_plain_login_sees_the_holder_hidden(holder_pid).await;

    // Ending the holder rolls its UPDATE back and lets checkout through.
    setup
        .execute("SELECT pg_terminate_backend($1)", &[&holder_pid])
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), 1);
    let status: String = setup
        .query_one("SELECT status FROM sqz_admin_lock WHERE id = 1", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(status, "paid");
    activity_until(&server, |activity| activity.session(holder_pid).is_none()).await;
    setup
        .batch_execute("DROP TABLE sqz_admin_lock; DROP ROLE sqz_admin_nobody;")
        .await
        .unwrap();
}

#[tokio::test]
async fn health_reads_the_statements_once_created_and_hides_others_text() {
    use sequelizer_engine::health::Statements;

    let admin = admin().await;
    for sql in [
        "DROP DATABASE IF EXISTS sqz_health WITH (FORCE)",
        "DROP ROLE IF EXISTS sqz_health_ro",
        "CREATE ROLE sqz_health_ro LOGIN PASSWORD 'sqz'",
        "CREATE DATABASE sqz_health",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
    let server = Server::connect(&options_for("sqz_health")).await.unwrap();
    // The servers load the module at start; this database hasn't created
    // it yet, and a superuser may.
    let health = server.health().await.unwrap();
    assert_eq!(health.statements, Statements::NotCreated { may: true });
    assert!(health.at > 0);

    let db = admin_of("sqz_health").await;
    db.batch_execute(
        "CREATE EXTENSION pg_stat_statements;
         CREATE TABLE sqz_health_t (id int) WITH (autovacuum_enabled = false);
         INSERT INTO sqz_health_t SELECT g FROM generate_series(1, 2000) g;",
    )
    .await
    .unwrap();
    for _ in 0..3 {
        db.batch_execute("SELECT 'sqz_health_marker', count(*) FROM sqz_health_t")
            .await
            .unwrap();
    }
    // Constants become $1 in the statistics: it is known by its shape.
    let ours = |query: &str| query.starts_with("SELECT $1, count(*) FROM sqz_health_t");
    let health = server.health().await.unwrap();
    let Statements::Ready(totals) = &health.statements else {
        panic!("{:?}", health.statements);
    };
    let marker = totals.statements.iter().find(|s| ours(&s.query)).unwrap();
    assert_eq!(marker.calls, 3);
    assert_eq!(&*marker.login, "postgres");
    assert!(totals.all.calls >= 3);
    assert!(totals.reset.is_some());
    // A reading taken now, then three more calls: the span has them alone.
    let then = totals.reading(health.at);
    for _ in 0..3 {
        db.batch_execute("SELECT 'sqz_health_marker', count(*) FROM sqz_health_t")
            .await
            .unwrap();
    }
    let Statements::Ready(later) = server.health().await.unwrap().statements else {
        panic!("the statements went away");
    };
    let since = later.since(&then).unwrap();
    let marker = since.statements.iter().find(|s| ours(&s.query)).unwrap();
    assert_eq!(marker.calls, 3);

    // A plain login sees every statement counted, but not others' text.
    let plain = Server::connect(
        &sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_health_ro", "sqz_health")
            .with_port(setup::port())
            .with_password("sqz")
            .with_tls(Tls::Off),
    )
    .await
    .unwrap();
    let Statements::Ready(theirs) = plain.health().await.unwrap().statements else {
        panic!("a plain login reads the statements too");
    };
    assert!(!theirs.statements.iter().any(|s| ours(&s.query)));
    assert!(theirs.hidden.calls >= 6, "{:?}", theirs.hidden);
    drop((plain, server, db));
    for sql in [
        "DROP DATABASE sqz_health WITH (FORCE)",
        "DROP ROLE sqz_health_ro",
    ] {
        admin.batch_execute(sql).await.unwrap();
    }
}

#[tokio::test]
async fn a_columns_values_are_listed_from_statistics_and_read_bounded() {
    let setup = admin().await;
    setup
        .batch_execute(
            "DROP SCHEMA IF EXISTS sqz_values CASCADE;
             CREATE SCHEMA sqz_values;
             CREATE TABLE sqz_values.categories (id int, name text, note varchar(20));
             INSERT INTO sqz_values.categories
                 SELECT g, CASE g % 3 WHEN 0 THEN 'Clothing' WHEN 1 THEN 'Shoes' ELSE 'Kids'' wear' END, NULL
                 FROM generate_series(1, 300) g;
             CREATE TABLE sqz_values.secret (code text);
             ALTER TABLE sqz_values.secret ENABLE ROW LEVEL SECURITY;
             CREATE VIEW sqz_values.names AS SELECT name FROM sqz_values.categories;
             ANALYZE sqz_values.categories;",
        )
        .await
        .unwrap();
    let mut server = server().await;
    let columns: Vec<_> = server
        .value_columns()
        .await
        .unwrap()
        .into_iter()
        .filter(|c| &*c.schema == "sqz_values")
        .collect();
    let named = |table: &str, column: &str| {
        columns
            .iter()
            .find(|c| &*c.table == table && &*c.column == column)
            .cloned()
    };
    let name = named("categories", "name").unwrap();
    assert_eq!(name.distinct, Some(3));
    assert!(!name.secured);
    assert!(named("secret", "code").unwrap().secured);
    assert!(named("names", "name").is_none(), "views are never listed");
    assert!(named("categories", "id").is_none(), "only text columns");

    let read = server
        .column_values(
            ("sqz_values", "categories", "name"),
            2,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(
        read.values,
        vec![Box::from("Clothing"), Box::from("Kids' wear")]
    );
    assert!(read.more);
    let all = server
        .column_values(
            ("sqz_values", "categories", "name"),
            10,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(all.values.len(), 3);
    assert!(!all.more);
    setup
        .batch_execute("DROP SCHEMA sqz_values CASCADE")
        .await
        .unwrap();
}

/// A value in another case is found as it is written, one nobody has
/// isn't, and what is there, and when, is said.
#[tokio::test]
async fn probes_say_what_is_there() {
    use sequelizer_engine::Dialect;
    use sequelizer_pg::values::{held_probe, span_probe, spelled_probe};
    let setup = &admin().await;
    setup
        .batch_execute(
            "DROP SCHEMA IF EXISTS sqz_probes CASCADE;
             CREATE SCHEMA sqz_probes;
             CREATE TABLE sqz_probes.categories (name text);
             INSERT INTO sqz_probes.categories
                 VALUES ('Clothing'), ('Clothing'), ('Kids'' wear'), ('Kids'' wear'), ('Shoes'), (NULL);
             CREATE TABLE sqz_probes.days (at timestamptz);
             INSERT INTO sqz_probes.days VALUES ('2026-09-02 12:00'), ('2026-10-03 12:00')",
        )
        .await
        .unwrap();
    let name = ("sqz_probes", "categories", "name");
    let one = |sql: String| async move {
        let rows = setup.query(&sql, &[]).await.unwrap();
        rows.iter()
            .map(|row| row.get::<_, String>(0))
            .collect::<Vec<_>>()
    };
    let found = one(spelled_probe(
        name,
        &["none", "KIDS' WEAR"],
        Dialect::Postgres,
    ))
    .await;
    assert_eq!(found, ["Kids' wear"]);
    assert_eq!(
        one(spelled_probe(name, &["hats"], Dialect::Postgres))
            .await
            .len(),
        0
    );
    let held = one(held_probe(name, 2, Dialect::Postgres)).await;
    assert_eq!(held, ["Clothing", "Kids' wear"], "as many of each");

    let days = ("sqz_probes", "days", "at");
    for (between, within) in [
        (("2026-10-01", "2026-11-01"), "t"),
        (("2026-11-01", "2026-12-01"), "f"),
    ] {
        let sql = span_probe(days, between, Dialect::Postgres);
        let sql = format!("SELECT concat_ws(' ', first, last, within) FROM ({sql}) AS span");
        assert_eq!(one(sql).await, [format!("2026-09-02 2026-10-03 {within}")]);
    }
    setup
        .batch_execute("DROP SCHEMA sqz_probes CASCADE")
        .await
        .unwrap();
}

/// What a person says is held against the rows, as the AI's read-only
/// session: how many a rule drops (NULL with them), whether values
/// repeat, and the dates a code's rows have.
#[tokio::test]
async fn a_persons_words_are_held_against_the_rows() {
    use sequelizer_context::atlas::{Probe, Seen};
    use sequelizer_engine::Dialect;
    use sequelizer_pg::atlas::{probe_sql, seen};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_against CASCADE;
         CREATE SCHEMA sqz_against;
         CREATE TABLE sqz_against.refunds
           (id int, order_id int, status smallint, reason text, paid_at timestamptz);
         INSERT INTO sqz_against.refunds
           SELECT g, g % 40, CASE WHEN g <= 90 THEN 7 ELSE 1 END,
                  CASE WHEN g % 10 = 0 THEN NULL ELSE 'it''s late' END,
                  CASE WHEN g <= 90 THEN now() END
           FROM generate_series(1, 100) g;
         ANALYZE sqz_against.refunds;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    let left_out = |column: &str, value: &str, leaves_out, sample| Probe::LeftOut {
        column: column.into(),
        values: vec![value.into()],
        leaves_out,
        sample,
    };
    let dropped = |dropped| Seen::LeftOut { rows: 100, dropped };
    for (probe, expected) in [
        (left_out("status", "7", true, None), dropped(90)),
        (left_out("status", "7", false, None), dropped(10)),
        (left_out("reason", "it's late", false, None), dropped(10)),
        (left_out("reason", "other", true, None), dropped(10)),
        (left_out("status", "7", true, Some(100)), dropped(90)),
        (
            Probe::Repeats {
                columns: vec!["order_id".into()],
            },
            Seen::Repeats {
                rows: 100,
                distinct: 40,
            },
        ),
        (
            Probe::Repeats {
                columns: vec!["order_id".into(), "id".into()],
            },
            Seen::Repeats {
                rows: 100,
                distinct: 100,
            },
        ),
        (
            Probe::Filled {
                column: "status".into(),
                value: "7".into(),
                times: vec!["paid_at".into()],
            },
            Seen::Filled {
                rows: 90,
                filled: vec![90],
            },
        ),
    ] {
        let sql = probe_sql(
            &Name::new("sqz_against", "refunds"),
            &probe,
            Dialect::Postgres,
        );
        let rows = ai.read(&sql).await.unwrap();
        assert_eq!(seen(&probe, &rows.rows), Some(expected), "{sql}");
    }
    db.batch_execute("DROP SCHEMA sqz_against CASCADE")
        .await
        .unwrap();
}

/// The Atlas's probes run as the AI's read-only session and read back
/// what each fact is checked against: a range with decimals, the codes a
/// column holds, and values with no row to join.
#[tokio::test]
async fn the_atlas_probes_read_ranges_codes_and_unmatched_joins() {
    use sequelizer_context::atlas::{Probe, Seen};
    use sequelizer_engine::Dialect;
    use sequelizer_pg::atlas::{probe_sql, seen};

    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_atlas CASCADE;
         CREATE SCHEMA sqz_atlas;
         CREATE TABLE sqz_atlas.invoices (id int PRIMARY KEY);
         INSERT INTO sqz_atlas.invoices SELECT g FROM generate_series(1, 97) g;
         CREATE TABLE sqz_atlas.payouts (id int, invoice_id int, fee numeric, reason smallint);
         INSERT INTO sqz_atlas.payouts
           SELECT g, g, CASE WHEN g % 10 = 0 THEN g + 0.5 ELSE g END, g % 3 + 1
           FROM generate_series(1, 100) g;",
    )
    .await
    .unwrap();
    let mut server = server().await;
    let mut ai = server
        .ai_session(AiAccess::Read, Limits::default())
        .unwrap();
    let payouts = Name::new("sqz_atlas", "payouts");
    let read = async |ai: &mut AiSession<'_>, probe: &Probe| {
        let rows = ai
            .read(&probe_sql(&payouts, probe, Dialect::Postgres))
            .await
            .unwrap();
        seen(probe, &rows.rows).unwrap()
    };
    assert_eq!(
        read(
            &mut ai,
            &Probe::Range {
                column: "fee".into()
            }
        )
        .await,
        Seen::Range {
            rows: 100,
            fractional: 10,
            min: Some(1.0),
            max: Some(100.5)
        }
    );
    assert_eq!(
        read(
            &mut ai,
            &Probe::Values {
                column: "reason".into()
            }
        )
        .await,
        Seen::Values {
            rows: 100,
            values: vec![("2".into(), 34), ("1".into(), 33), ("3".into(), 33)]
        }
    );
    let matches = Probe::Matches {
        column: "invoice_id".into(),
        to: Name::new("sqz_atlas", "invoices"),
        to_column: "id".into(),
    };
    assert_eq!(
        read(&mut ai, &matches).await,
        Seen::Matches {
            checked: 100,
            missing: 3
        }
    );
    drop(ai);
    db.batch_execute("DROP SCHEMA sqz_atlas CASCADE")
        .await
        .unwrap();
}

/// The statistics compared between environments: a number's range, middle
/// and decimals, the common values with their shares, how often a value
/// repeats; nothing of a column never analysed, or that isn't there.
#[tokio::test]
async fn column_statistics_tell_cents_from_euros() {
    let db = admin().await;
    db.batch_execute(
        "DROP SCHEMA IF EXISTS sqz_fits CASCADE;
         CREATE SCHEMA sqz_fits;
         CREATE TABLE sqz_fits.refunds (id int, cents bigint, euros numeric(10,2), status int,
             odd float8);
         INSERT INTO sqz_fits.refunds
         SELECT g, g * 100, g + 0.25, CASE WHEN g % 10 = 0 THEN 9 ELSE 1 END,
                CASE WHEN g % 2 = 0 THEN 'NaN'::float8 WHEN g % 3 = 0 THEN 'Infinity' ELSE 2 END
         FROM generate_series(1, 1000) g;
         CREATE TABLE sqz_fits.fresh (id int);
         ANALYZE sqz_fits.refunds;",
    )
    .await
    .unwrap();
    let server = server().await;
    let refunds = Name::new("sqz_fits", "refunds");
    let asked = vec![
        (
            refunds.clone(),
            ["id", "cents", "euros", "status", "odd", "gone"]
                .map(Box::from)
                .to_vec(),
        ),
        (Name::new("sqz_fits", "fresh"), vec!["id".into()]),
    ];
    let all = server.column_stats(&asked).await.unwrap();
    assert_eq!(all.len(), 1, "never analysed, it says nothing");
    let stats = &all[&refunds];
    assert_eq!(stats.len(), 5);
    assert_eq!(stats["id"].distinct, Some(-1.0));
    let cents = &stats["cents"];
    assert_eq!(cents.decimals, Some(false));
    assert_eq!((cents.low, cents.high), (Some(100.0), Some(100_000.0)));
    let middle = cents.middle.unwrap();
    assert!((40_000.0..60_000.0).contains(&middle), "{middle}");
    assert_eq!(stats["euros"].decimals, Some(true));
    let shares: Vec<String> = stats["status"]
        .common
        .iter()
        .map(|(value, share)| format!("{value}: {share:.2}"))
        .collect();
    assert_eq!(shares, ["1: 0.90", "9: 0.10"]);
    assert_eq!(stats["odd"].high, Some(2.0), "NaN and infinity left out");
    assert!(server.column_stats(&[]).await.unwrap().is_empty());
    db.batch_execute("DROP SCHEMA sqz_fits CASCADE")
        .await
        .unwrap();
}

/// The server says whose column each of a result's is: under another name
/// and beside a dropped one too, never a computed one's, and in the
/// person's open transaction.
#[tokio::test]
async fn a_results_columns_are_known_by_their_table() {
    let mut server = server().await;
    for sql in [
        "DROP TABLE IF EXISTS public.sqz_origins",
        "CREATE TABLE public.sqz_origins (gone int, status int, note text)",
        "ALTER TABLE public.sqz_origins DROP COLUMN gone",
        "BEGIN",
    ] {
        server.run(sql, 1).await.unwrap();
    }
    let sql = "SELECT note AS status, status AS s, status + 1 AS note FROM public.sqz_origins";
    let Outcome::Rows(rows) = server.run(sql, 1).await.unwrap() else {
        panic!("no rows");
    };
    let from: Vec<_> = rows.columns.iter().map(|c| c.from).collect();
    assert_eq!(from[2], None, "computed");
    let asked: Vec<_> = from.iter().copied().flatten().collect();
    let mut found = server.origins(&asked).await.unwrap();
    found.sort_by_key(|(origin, ..)| *origin);
    let found: Vec<_> = found
        .iter()
        .map(|(origin, table, column)| (*origin, table.to_string(), &**column))
        .collect();
    let table = "public.sqz_origins".to_owned();
    assert_eq!(
        found,
        [
            (asked[1], table.clone(), "status"),
            (asked[0], table, "note")
        ]
    );
    server.run("ROLLBACK", 1).await.unwrap();
    server
        .run("DROP TABLE public.sqz_origins", 1)
        .await
        .unwrap();
    assert_eq!(server.origins(&asked).await.unwrap(), Vec::new());
    assert_eq!(server.origins(&[]).await.unwrap(), Vec::new());
}

/// A login refused is told apart from a wrong statement, and who owns
/// what it may not touch can be asked, in an open transaction too.
#[tokio::test]
async fn who_owns_what_a_login_may_not_touch_can_be_asked() {
    let mut setup = server().await;
    for sql in [
        "DROP TABLE IF EXISTS public.sqz_owned",
        "CREATE TABLE public.sqz_owned (id int)",
        "BEGIN",
        "SET LOCAL ROLE pg_monitor",
    ] {
        setup.run(sql, 1).await.unwrap();
    }
    let error = setup
        .run("COMMENT ON TABLE public.sqz_owned IS 'x'", 1)
        .await
        .unwrap_err();
    assert!(error.not_allowed());
    assert_eq!(error.not_allowed_on(), Some("sqz_owned"));
    setup.run("ROLLBACK", 1).await.unwrap();
    let error = setup.run("SELECT nothing", 1).await.unwrap_err();
    assert!(!error.not_allowed() && error.not_allowed_on().is_none());

    setup.run("BEGIN", 1).await.unwrap();
    setup.run("SET LOCAL ROLE pg_monitor", 1).await.unwrap();
    let found = setup.owner_of("sqz_owned").await.unwrap();
    assert_eq!(&*found.acting, "pg_monitor");
    assert!(found.owner.is_some_and(|owner| *owner != *"pg_monitor"));
    let nowhere = setup.owner_of("sqz_nowhere").await.unwrap();
    assert_eq!(nowhere.owner, None);
    setup.run("SELECT 1", 1).await.unwrap();
    setup.run("ROLLBACK", 1).await.unwrap();
    setup.run("DROP TABLE public.sqz_owned", 1).await.unwrap();
}

/// A table read whole for a few rows, one whose index a function hides,
/// and an index nobody reads, as Optimise finds them, tries the index and
/// leaves nothing behind.
#[cfg(test)]
mod optimise {
    use std::time::{Duration, Instant};

    use sequelizer_engine::health::Statement;
    use sequelizer_engine::optimise::{Facts, Finding, Same, Trial, TrialStep, What, findings};
    use sequelizer_pg::Error;
    use sequelizer_pg::optimise::{CantTry, change_sql};

    use super::setup::{admin, server};

    fn statement(id: i64, query: &str) -> Statement {
        Statement {
            id,
            login: "app".into(),
            query: query.into(),
            calls: 90_000,
            total_ms: 2_700_000.,
            rows: 0,
        }
    }

    const BY_CUSTOMER: &str = "SELECT * FROM sqz_opt.orders o WHERE o.customer_id = $1 \
         AND o.status = $2 ORDER BY o.placed_at DESC LIMIT $3";
    const REPORT_MONTH: &str = "SELECT o.status, count(*) FROM sqz_opt.orders o \
         WHERE to_char(o.placed_at, 'YYYY-MM') = $1 GROUP BY o.status";

    async fn seed() -> tokio_postgres::Client {
        let db = admin().await;
        db.batch_execute(
            "DROP SCHEMA IF EXISTS sqz_opt CASCADE; CREATE SCHEMA sqz_opt;
             CREATE TABLE sqz_opt.orders (id bigint PRIMARY KEY, customer_id bigint NOT NULL,
                 status varchar(12) NOT NULL, placed_at timestamp NOT NULL, note text);
             INSERT INTO sqz_opt.orders SELECT n, (n * 7919) % 3000,
                 CASE WHEN n % 3 = 0 THEN 'paid' ELSE 'open' END,
                 '2026-01-01'::timestamp + (n % 360) * interval '1 day', repeat('x', 60)
                 FROM generate_series(1, 60000) n;
             CREATE INDEX orders_placed ON sqz_opt.orders (placed_at);
             CREATE INDEX orders_note ON sqz_opt.orders (note, id);
             CREATE INDEX orders_lower ON sqz_opt.orders (status, lower(note));",
        )
        .await
        .unwrap();
        db.batch_execute("VACUUM ANALYZE sqz_opt.orders")
            .await
            .unwrap();
        db
    }

    async fn facts(server: &sequelizer_pg::Server) -> Facts {
        let statements = [
            statement(1, BY_CUSTOMER),
            statement(2, REPORT_MONTH),
            statement(
                3,
                "SELECT count(*) FROM pg_catalog.pg_class WHERE relname = $1",
            ),
            // Cut short, two at once, and one that isn't a query.
            statement(4, "SELECT * FROM sqz_opt.orders WHERE cust"),
            statement(5, "SELECT 1; DROP TABLE sqz_opt.orders"),
            statement(6, "VACUUM sqz_opt.orders"),
        ];
        server
            .optimise(&statements, 7. * 86_400., 1e8)
            .await
            .unwrap()
    }

    /// The queries and the table's indexes, as the server keeps them.
    fn what_was_read(facts: &Facts) {
        // The catalog's own is left out; what can't be planned keeps its
        // times.
        let ids: Vec<i64> = facts.queries.iter().map(|q| q.id).collect();
        assert_eq!(ids, [1, 2, 4, 5, 6]);
        let table = facts.table("sqz_opt", "orders").unwrap();
        assert!(table.rows >= 60_000 && table.pages > 100);
        let keys: Vec<(&str, usize, bool)> = table
            .indexes
            .iter()
            .map(|i| (&*i.name, i.columns.len(), i.rule))
            .collect();
        assert_eq!(
            keys,
            [
                ("orders_lower", 1, false),
                ("orders_note", 2, false),
                ("orders_pkey", 1, true),
                ("orders_placed", 1, false),
            ]
        );
    }

    /// One test, as the parts share the schema.
    #[tokio::test]
    async fn an_index_is_found_tried_and_undone() {
        let db = seed().await;
        let server = server().await;
        let facts = facts(&server).await;
        what_was_read(&facts);

        let found = findings(&facts);
        let titles: Vec<String> = found.iter().map(Finding::title).collect();
        assert!(
            titles.contains(&"Index orders by customer and status".to_owned()),
            "{titles:?}"
        );
        let finding = found
            .iter()
            .find(|f| matches!(f.what, What::Index(_)))
            .unwrap();
        assert!(
            change_sql(finding)
                .unwrap()
                .ends_with("ON sqz_opt.orders (customer_id, status, placed_at DESC);"),
            "{:?}",
            change_sql(finding)
        );
        assert!(
            found
                .iter()
                .any(|f| matches!(&f.what, What::Hidden { hidden, .. }
            if &*hidden.column == "placed_at")),
            "{found:?}"
        );

        let What::Index(index) = &finding.what else {
            unreachable!()
        };
        let trial = Trial {
            schema: "sqz_opt".into(),
            table: "orders".into(),
            index: index.clone(),
            query: facts.query(1).unwrap().clone(),
            others: vec![
                facts.query(2).unwrap().clone(),
                facts.query(4).unwrap().clone(),
            ],
        };
        let steps = std::sync::Mutex::new(Vec::new());
        let tried = server
            .try_index(&trial, |step| steps.lock().unwrap().push(step))
            .await
            .unwrap();
        assert_eq!((tried.before.len(), tried.after.len()), (20, 20));
        assert_eq!(tried.used, 20);
        assert!(tried.helped() && tried.faster() > 3., "{tried:?}");
        assert_eq!(tried.others.len(), 1, "the one cut short isn't run");
        assert!(tried.bytes > 500_000);
        assert_eq!(tried.rows, 60_000);
        let steps = steps.into_inner().unwrap();
        assert_eq!(steps.first(), Some(&TrialStep::Before(1)));
        assert_eq!(steps.last(), Some(&TrialStep::Undoing));
        let left: i64 = db
            .query_one(
                "SELECT count(*) FROM pg_indexes WHERE schemaname = 'sqz_opt'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(left, 4, "nothing is left behind");

        // A write, or a value nobody can choose, isn't tried; the session
        // goes on.
        for sql in [
            "UPDATE sqz_opt.orders SET note = 'y' WHERE customer_id = $1 AND status = $2",
            "SELECT * FROM sqz_opt.orders WHERE customer_id = $1 AND status = $2 AND note LIKE $3",
        ] {
            let mut trial = trial.clone();
            trial.query.sql = sql.into();
            let refused = server.try_index(&trial, |_| {}).await.unwrap_err();
            let Error::CantTry(why) = &refused else {
                panic!("{refused}");
            };
            assert!(
                matches!(**why, CantTry::NoValues(_) | CantTry::Writes),
                "{refused}"
            );
        }

        left_half_way(&server, &db, &trial).await;
        rewrite(&server, &facts).await;
        db.batch_execute("DROP SCHEMA sqz_opt CASCADE")
            .await
            .unwrap();
    }

    /// Given up while its index is being made, it lets go at once.
    async fn left_half_way(
        server: &sequelizer_pg::Server,
        db: &tokio_postgres::Client,
        trial: &Trial,
    ) {
        // Making the index waits for this, up to its three seconds.
        db.batch_execute("BEGIN; LOCK TABLE sqz_opt.orders IN ROW EXCLUSIVE MODE")
            .await
            .unwrap();
        let building = tokio::sync::Notify::new();
        let say = |step| {
            if matches!(step, TrialStep::Building { .. }) {
                building.notify_one();
            }
        };
        tokio::select! {
            tried = server.try_index(trial, say) => panic!("not left: {tried:?}"),
            () = async {
                building.notified().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            } => {}
        }
        let left = Instant::now();
        server.undo_trial().await;
        assert!(
            left.elapsed() < Duration::from_secs(1),
            "{:?}",
            left.elapsed()
        );
        db.batch_execute("COMMIT").await.unwrap();
        assert!(!server.inside_transaction().await.unwrap());
    }

    async fn rewrite(server: &sequelizer_pg::Server, facts: &Facts) {
        let report = facts.query(2).unwrap();
        let range = "SELECT o.status, count(*) FROM sqz_opt.orders o \
             WHERE o.placed_at >= to_date($1, 'YYYY-MM') \
             AND o.placed_at < to_date($1, 'YYYY-MM') + interval '1 month' GROUP BY o.status;";
        let compared = server.compare_rewrite(report, range).await.unwrap();
        assert_eq!(compared.len(), 6);
        assert!(
            compared.iter().all(|c| c.same == Same::Yes && c.rows == 2),
            "{compared:?}"
        );
        assert_eq!(&*compared[0].values, "2026-12");
        // As the server's statistics have it, without its constants: the
        // format is one only a person can say.
        let mut bare = report.clone();
        bare.sql = report.sql.replace("'YYYY-MM'", "$2").into();
        for scan in &mut bare.scans {
            for hidden in &mut scan.hidden {
                hidden.expression = "to_char(placed_at, $2)".into();
            }
        }
        let range_2 = range.replace("'YYYY-MM'", "$2");
        let refused = server.compare_rewrite(&bare, &range_2).await.unwrap_err();
        let Error::CantTry(why) = &refused else {
            panic!("{refused}");
        };
        assert!(
            matches!(&**why, CantTry::NoValues(missing) if **missing == [2]),
            "{refused}"
        );
        bare.given = vec![(2, "YYYY-MM".into())];
        let compared = server.compare_rewrite(&bare, &range_2).await.unwrap();
        assert!(
            compared.len() == 6 && compared.iter().all(|c| c.same == Same::Yes),
            "{compared:?}"
        );
        let wrong = range.replace("1 month", "2 days");
        let compared = server.compare_rewrite(report, &wrong).await.unwrap();
        assert!(compared.iter().any(|c| matches!(c.same, Same::No { .. })));
        for bad in [
            "DELETE FROM sqz_opt.orders WHERE status = $1 RETURNING 1",
            "SELECT 1) x; DROP TABLE sqz_opt.orders; --",
            "SELECT pg_terminate_backend(0), $1",
        ] {
            assert!(server.compare_rewrite(report, bad).await.is_err(), "{bad}");
        }
        assert_eq!(
            server.compare_rewrite(report, range).await.unwrap().len(),
            6
        );
    }
}

mod monitor {
    use sequelizer_engine::monitor::{Now, Which};
    use sequelizer_engine::sessions::State;

    use super::setup::{admin, port, server};

    #[cfg(test)]
    async fn until(server: &sequelizer_pg::Server, ready: impl Fn(&Now) -> bool) -> Now {
        for _ in 0..50 {
            let now = server.now().await.unwrap();
            if ready(&now) {
                return now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the server never came to what the test waits for");
    }

    #[cfg(test)]
    async fn pid(client: &tokio_postgres::Client) -> i32 {
        let asked = client.query_one("SELECT pg_backend_pid()", &[]).await;
        asked.unwrap().get(0)
    }

    /// Who waits, on whom, and who only sits there; to a login that may
    /// not look, the same without what others run.
    #[tokio::test]
    async fn the_server_as_it_is_now() {
        let setup = admin().await;
        setup
            .batch_execute(
                "DROP TABLE IF EXISTS sqz_monitor_rows;
                 CREATE TABLE sqz_monitor_rows (id int);
                 DROP ROLE IF EXISTS sqz_monitor_nobody;
                 CREATE ROLE sqz_monitor_nobody LOGIN PASSWORD 'sqz';",
            )
            .await
            .unwrap();
        let (holder, waiter, idle) = (admin().await, admin().await, admin().await);
        let pids = (pid(&holder).await, pid(&waiter).await, pid(&idle).await);
        holder
            .batch_execute("BEGIN; LOCK TABLE sqz_monitor_rows")
            .await
            .unwrap();
        let waits =
            tokio::spawn(async move { waiter.batch_execute("TABLE sqz_monitor_rows").await });

        let server = server().await;
        let now = until(&server, |now| {
            now.stuck().iter().any(|chain| chain.head == pids.0)
        })
        .await;
        let one = |pid: i32| now.activity.session(pid).unwrap();
        assert_eq!(one(pids.0).doing(), "Idle in a transaction");
        assert_eq!(one(pids.1).doing(), format!("Waiting on {}", pids.0));
        assert_eq!(one(pids.2).state, State::Idle);
        assert!(one(pids.2).since.is_some_and(|since| since <= now.at));
        assert!(now.listed(Which::Idle).iter().any(|s| s.pid == pids.2));
        assert!(now.activity.sees_all && now.activity.total <= now.activity.max);
        assert!(now.from_memory.is_some_and(|share| share <= 100.));
        assert!(now.upstream.is_none() && &*now.login == "postgres");

        let nobody =
            sequelizer_pg::ConnectOptions::new("127.0.0.1", "sqz_monitor_nobody", "postgres")
                .with_port(port())
                .with_password("sqz")
                .with_tls(sequelizer_pg::Tls::Off);
        let nobody = sequelizer_pg::Server::connect(&nobody).await.unwrap();
        let limited = nobody.now().await.unwrap();
        assert!(!limited.activity.sees_all);
        assert_eq!(&*limited.login, "sqz_monitor_nobody");
        assert_eq!(limited.activity.session(pids.0).unwrap().query, None);
        // Not what they run, but who waits on whom.
        assert!(limited.stuck().iter().any(|chain| chain.head == pids.0));
        assert_eq!(
            &*limited.activity.session(pids.1).unwrap().blocked_by,
            [pids.0]
        );
        drop(nobody);

        holder.batch_execute("COMMIT").await.unwrap();
        waits.await.unwrap().unwrap();
        until(&server, |now| {
            now.stuck().iter().all(|chain| chain.head != pids.0)
        })
        .await;
        setup
            .batch_execute("DROP TABLE sqz_monitor_rows; DROP ROLE sqz_monitor_nobody")
            .await
            .unwrap();
    }
}

/// A value inside a JSON column is read as a column of its own: after the
/// table's, cut and read whole as they are, and written to a file.
#[tokio::test]
async fn a_json_member_is_read_as_a_column() {
    use sequelizer_engine::export::{Format, Kind};
    use sequelizer_engine::json::Step;
    use sequelizer_engine::rows::{Export, Member, RowValue};
    use sequelizer_pg::keyset::TableQuery;

    let db = admin().await;
    db.batch_execute(
        r#"DROP SCHEMA IF EXISTS sqz_member CASCADE; CREATE SCHEMA sqz_member;
        CREATE TABLE sqz_member.events (id int PRIMARY KEY, "Doc" jsonb);
        INSERT INTO sqz_member.events VALUES
          (1, '{"it''s": {"city": "Lisbon"}, "tags": ["a", "b"]}'),
          (2, jsonb_build_object('it''s', jsonb_build_object('city', repeat('x', 9000)))),
          (3, '[1]'), (4, NULL)"#,
    )
    .await
    .unwrap();
    let mut server = server().await;
    let table = server.table("sqz_member", "events").await.unwrap().unwrap();
    let key = table.key.unwrap();
    let members = [
        Member::of("Doc", &[Step::Key("it's".into()), Step::Key("city".into())]),
        Member::of("Doc", &[Step::Key("tags".into()), Step::Index(1)]),
    ];
    let own = [Box::from("id"), Box::from("Doc")];
    let query = TableQuery {
        schema: "sqz_member",
        table: "events",
        key: &key,
        filters: &[],
        columns: Some(&own),
        members: &members,
        order: None,
    };
    let open = server.open_table_rows(&query, 2).await.unwrap();
    let names: Vec<&str> = open.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["id", "Doc", "Doc.it's.city", "Doc.tags.1"]);
    let said = |at| match open.first.cell(0, at) {
        Some(Cell::Text { text, .. }) => text,
        _ => panic!("a text"),
    };
    assert_eq!((said(2), said(3)), ("Lisbon", "b"));
    let Some(Cell::Text { text: start, cut }) = open.first.cell(1, 2) else {
        panic!("a text");
    };
    assert!(cut && start.len() < 9000);
    let whole = server
        .row_value(&query, &["2".into()], "Doc.it's.city")
        .await
        .unwrap();
    assert_eq!(whole, RowValue::Text("x".repeat(9000)));
    let rest = server
        .table_page(&query, Some(&["2".into()]), 0, 2, 2, 4)
        .await
        .unwrap();
    assert_eq!(
        rest.cell(0, 2),
        Some(Cell::Null),
        "a list has no such member"
    );
    assert_eq!(rest.cell(1, 2), Some(Cell::Null));
    assert_eq!(server.count_table(&query).await.unwrap(), 4);
    let columns: Vec<(Box<str>, Kind)> = names
        .iter()
        .map(|name| (Box::from(*name), Kind::Text))
        .collect();
    let part = server
        .export_part(&query, None, 1, &columns, Export::Text(Format::Csv))
        .await
        .unwrap();
    assert!(part.text.starts_with("id,Doc,Doc.it's.city,Doc.tags.1\n"));
    assert!(part.text.ends_with(",Lisbon,b\n"), "{}", part.text);
    db.batch_execute("DROP SCHEMA sqz_member CASCADE")
        .await
        .unwrap();
}
