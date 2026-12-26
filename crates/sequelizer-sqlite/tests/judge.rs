//! A query judged against tables that are somewhere else.
#![expect(clippy::unwrap_used, reason = "a test that fails is a failed test")]

use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, Marked, MarkedColumn, Personal};
use sequelizer_sqlite::{Judge, Made, Reading};

const SHOP: [(&str, &str); 10] = [
    // Listed before what it reads.
    (
        "mails",
        "CREATE VIEW mails AS SELECT id, email AS m FROM people",
    ),
    (
        "people",
        "CREATE TABLE people (id INTEGER PRIMARY KEY, email TEXT, city TEXT)",
    ),
    (
        "large",
        "CREATE VIEW large AS SELECT total FROM orders WHERE total > 5",
    ),
    (
        "orders",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, person INT, total REAL)",
    ),
    ("docs", "CREATE VIRTUAL TABLE docs USING fts5(body)"),
    (
        "docs_content",
        "CREATE TABLE 'docs_content'(id INTEGER PRIMARY KEY, c0)",
    ),
    // A kind of index this SQLite doesn't have, and the table behind it.
    ("near", "CREATE VIRTUAL TABLE near USING elsewhere(v)"),
    (
        "near_data",
        "CREATE TABLE near_data (id INTEGER, words TEXT)",
    ),
    (
        "sqlite_stat4",
        "CREATE TABLE sqlite_stat4(tbl,idx,neq,nlt,ndlt,sample)",
    ),
    // Never two statements, whatever a server lists.
    ("two", "CREATE TABLE two (a); CREATE TABLE three (a)"),
];

fn judge() -> Judge {
    Judge::new(&SHOP.map(|(name, sql)| Made { name, sql })).unwrap()
}

fn reading(scope: AiScope) -> Reading {
    Reading {
        access: AiAccess::Read,
        scope,
        limits: Limits::default(),
        personal: (
            Personal::Never,
            [MarkedColumn {
                schema: "main".into(),
                table: "people".into(),
                column: "email".into(),
            }]
            .into_iter()
            .collect::<Marked>(),
        ),
    }
}

#[test]
fn plain_reads_are_let_through() {
    let (judge, reading) = (judge(), reading(AiScope::everything()));
    for sql in [
        "SELECT city, count(*) FROM people GROUP BY 1",
        "WITH big AS (SELECT * FROM orders WHERE total > 5) SELECT sum(total) FROM big",
        "SELECT total FROM large",
        "SELECT body FROM docs WHERE docs MATCH 'red'",
        "SELECT value FROM json_each('[1,2]')",
    ] {
        judge
            .allows(sql, &reading)
            .unwrap_or_else(|why| unreachable!("{sql}: {why}"));
    }
}

#[test]
fn anything_else_is_refused() {
    let (judge, all) = (judge(), reading(AiScope::everything()));
    for sql in [
        // A personal column, however it is reached.
        "SELECT email FROM people",
        "SELECT * FROM people",
        "SELECT m FROM mails",
        // A view is read whole, as in a file.
        "SELECT id FROM mails",
        "SELECT id FROM people WHERE email LIKE 'a%'",
        "SELECT (SELECT max(email) FROM people) FROM orders",
        "SELECT id FROM orders ORDER BY (SELECT email FROM people LIMIT 1)",
        // Changes, however they are put.
        "DELETE FROM orders",
        "WITH x AS (SELECT 1) INSERT INTO orders SELECT 9, 9, 9",
        "DELETE FROM orders RETURNING id",
        "SELECT 1; DELETE FROM orders",
        "DROP TABLE orders",
        "PRAGMA user_version = 5",
        "SELECT * FROM pragma_table_info('people')",
        "ATTACH 'x.db' AS x",
        "COMMIT",
        "SELECT load_extension('x')",
        // Not known here, or the engine's own.
        "SELECT * FROM nothing",
        "SELECT words FROM near_data",
        "SELECT c0 FROM docs_content",
        "SELECT sample FROM sqlite_stat4",
        "SELECT name FROM dbstat",
        "SELECT a FROM two",
        "SELECT a FROM three",
        "SELECT only_there(id) FROM orders",
        "SELECT \"nope\" FROM orders",
    ] {
        assert!(judge.allows(sql, &all).is_err(), "{sql}");
    }

    let orders = reading(AiScope::parse("main.orders").unwrap());
    judge.allows("SELECT id FROM orders", &orders).unwrap();
    judge
        .allows("SELECT city FROM people", &orders)
        .unwrap_err();

    let only_suggests = Reading {
        access: AiAccess::SuggestOnly,
        ..all
    };
    judge.allows("SELECT 1", &only_suggests).unwrap_err();
}
