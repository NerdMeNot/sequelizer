//! Signing in, sessions, statements and their rows.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::common::{Shop, connected, options, port};
use sequelizer_engine::{ConnectProblem, Engine, Transaction};
use sequelizer_mysql::{ConnectOptions, Fresh, Ran};
use sequelizer_net::tls::{Tls, TlsFiles};

#[test]
fn it_signs_in_each_way_and_says_why_not() {
    let shop = Shop::with(
        "CREATE TABLE t (id INT PRIMARY KEY);
         CREATE USER IF NOT EXISTS 'sqz_native'@'%' IDENTIFIED BY 'p''w';
         GRANT ALL ON *.* TO 'sqz_native'@'%'",
    );
    let is_maria = shop.server.engine() == Engine::MariaDb;
    assert!(port() < 5600 || is_maria);
    let of = |options: ConnectOptions<'_>| connected(&shop.io, &options).map(|s| s.version());
    let base = options(&shop.name);
    // The password is checked in full the first time.
    let native = ConnectOptions {
        user: "sqz_native",
        password: Some("p'w"),
        ..base
    };
    of(ConnectOptions {
        tls: Tls::Require,
        ..native
    })
    .unwrap();
    of(native).unwrap();
    let problem = |options| of(options).unwrap_err().connect_problem();
    assert_eq!(
        problem(ConnectOptions {
            password: Some("no"),
            tls: Tls::Require,
            ..native
        }),
        ConnectProblem::PasswordRefused
    );
    assert_eq!(
        problem(ConnectOptions {
            password: None,
            tls: Tls::Require,
            ..native
        }),
        ConnectProblem::PasswordNeeded
    );
    assert_eq!(
        problem(ConnectOptions {
            database: "nope",
            ..base
        }),
        ConnectProblem::NoSuchDatabase
    );
    let none = of(ConnectOptions {
        database: "",
        ..base
    })
    .unwrap_err();
    assert_eq!(none.connect_problem(), ConnectProblem::NoSuchDatabase);
    assert!(none.to_string().contains(&shop.name), "{none}");
    // Its certificate is of a CA this Mac doesn't know, until it is given.
    let ca = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/test-mysql-tls/ca.crt"
    );
    let files = TlsFiles {
        ca: Some(std::fs::read(ca).unwrap().into()),
        client: None,
    };
    let sure = ConnectOptions {
        tls: Tls::VerifyFull,
        tls_files: Some(&files),
        ..base
    };
    of(ConnectOptions {
        host: "localhost",
        ..sure
    })
    .unwrap();
    assert_eq!(
        problem(ConnectOptions {
            tls: Tls::VerifyFull,
            ..base
        }),
        ConnectProblem::Tls
    );
    assert_eq!(
        problem(ConnectOptions { port: 1, ..base }),
        ConnectProblem::Unreachable
    );
}

/// Each way a server may ask for a password, without encryption, which is
/// where the password has to be proved or sealed: never remembered from a
/// time before, wrong once, and right.
#[test]
fn it_signs_in_without_encryption_too() {
    let shop = Shop::with("CREATE TABLE t (id INT PRIMARY KEY)");
    let rows = |sql: &str| shop.server.run(sql).map(drop);
    let is_maria = shop.server.engine() == Engine::MariaDb;
    let ways: &[&str] = if is_maria {
        // The older server has no `parsec`.
        &["ed25519", "parsec"]
    } else {
        &["caching_sha2_password", "sha256_password"]
    };
    let long = "a passw\u{f6}rd longer than the challenge, for it to go round";
    let mut tried = 0;
    for (way, password) in ways.iter().flat_map(|way| [(way, "p"), (way, long)]) {
        let user = format!("sqz_{way}");
        if is_maria {
            // There already, once a run before put it in.
            rows(&format!("INSTALL SONAME 'auth_{way}'")).ok();
        }
        rows(&format!("DROP USER IF EXISTS '{user}'@'%'")).unwrap();
        let made = rows(&if is_maria {
            format!("CREATE USER '{user}'@'%' IDENTIFIED VIA {way} USING PASSWORD('{password}')")
        } else {
            format!("CREATE USER '{user}'@'%' IDENTIFIED WITH {way} BY '{password}'")
        });
        if let Err(error) = made {
            assert_eq!(*way, "parsec", "{error}");
            continue;
        }
        rows(&format!("GRANT ALL ON *.* TO '{user}'@'%'")).unwrap();
        for tls in [Tls::Off, Tls::Require] {
            // What it remembers of who signed in is let go.
            rows("FLUSH PRIVILEGES").unwrap();
            let with = |password| ConnectOptions {
                user: &user,
                password: Some(password),
                tls,
                ..options(&shop.name)
            };
            let wrong = connected(&shop.io, &with("no")).unwrap_err();
            assert_eq!(
                wrong.connect_problem(),
                ConnectProblem::PasswordRefused,
                "{way}: {wrong}"
            );
            let right = connected(&shop.io, &with(password));
            right.unwrap_or_else(|why| panic!("{way}, {tls:?}: {why}"));
            tried += 1;
        }
        rows(&format!("DROP USER '{user}'@'%'")).unwrap();
    }
    assert!(tried >= 4, "{tried}");
}

/// Where a password is good for a while only, each connection after the
/// first asks for one of its own.
#[test]
fn a_password_that_runs_out_is_made_again() {
    let shop = Shop::with(
        "CREATE USER IF NOT EXISTS 'sqz_fresh'@'%' IDENTIFIED BY 'now';
         GRANT ALL ON *.* TO 'sqz_fresh'@'%'",
    );
    let made = Arc::new(AtomicUsize::new(0));
    let makes = |given: Result<&'static str, &'static str>| -> Fresh {
        let made = Arc::clone(&made);
        Arc::new(move || {
            made.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move { given.map(Box::from).map_err(Box::from) })
        })
    };
    let with = |fresh: &Fresh| {
        let options = ConnectOptions {
            user: "sqz_fresh",
            password: Some("now"),
            fresh: Some(fresh),
            tls: Tls::Require,
            ..options(&shop.name)
        };
        connected(&shop.io, &options).map(|server| server.version())
    };
    with(&makes(Ok("now"))).unwrap();
    assert!(made.load(Ordering::Relaxed) > 0);
    let stale = with(&makes(Ok("before"))).unwrap_err();
    assert_eq!(stale.connect_problem(), ConnectProblem::PasswordRefused);
    let none = with(&makes(Err("nobody is signed in"))).unwrap_err();
    assert_eq!(none.to_string(), "nobody is signed in");
}

#[test]
fn every_type_is_read_as_it_is_kept() {
    let shop = Shop::with(
        "CREATE TABLE t (id BIGINT UNSIGNED PRIMARY KEY, name VARCHAR(20), doc JSON, \
           raw VARBINARY(9), flags BIT(9), price DECIMAL(10,2), ratio DOUBLE, small TINYINT(1), \
           at DATETIME(3), day DATE, kind ENUM('a','b'), y YEAR, t TIME);
         INSERT INTO t VALUES (18446744073709551615, 'é''\\\\', '{\"a\": 1}', x'00FF', 257, 12.50, \
           0.1, 1, '2026-01-31 08:00:00.250', '2026-01-31', 'b', 2026, '-12:00:01');
         INSERT INTO t (id) VALUES (1)",
    );
    let rows = shop.rows("SELECT * FROM t ORDER BY id DESC");
    let row: Vec<&str> = rows[0].iter().flatten().map(String::as_str).collect();
    assert_eq!(
        row,
        [
            "18446744073709551615",
            "é'\\",
            "{\"a\": 1}",
            "x'00ff'",
            "257",
            "12.50",
            "0.1",
            "1",
            "2026-01-31 08:00:00.250",
            "2026-01-31",
            "b",
            "2026",
            "-12:00:01"
        ]
    );
    assert!(rows[1].iter().skip(1).all(Option::is_none));
    let Ran::Rows(open) = shop.server.run("SELECT *, id + 1 AS more FROM t").unwrap() else {
        panic!("rows")
    };
    let types: Vec<&str> = open.columns().iter().map(|c| &*c.type_name).collect();
    assert_eq!(
        types[..13],
        [
            "bigint unsigned",
            "varchar",
            "json",
            "varbinary",
            "bit",
            "decimal",
            "double",
            "tinyint(1)",
            "datetime",
            "date",
            "enum",
            "year",
            "time"
        ]
    );
    let origins: Vec<_> = open.columns().iter().filter_map(|c| c.from).collect();
    assert_eq!(origins.len(), 13, "the last is worked out");
    let named = shop.server.origins(&origins[..2]).unwrap();
    assert_eq!(named.len(), 2);
    assert!(
        named
            .iter()
            .any(|(_, t, c)| &*t.table == "t" && &**c == "name")
    );
}

/// A million rows, made by the server from a few.
const MANY: &str = "CREATE TABLE d (n INT PRIMARY KEY);
     INSERT INTO d VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9);
     CREATE TABLE big (id INT PRIMARY KEY, words VARCHAR(100));
     INSERT INTO big SELECT a.n + 10*b.n + 100*c.n + 1000*e.n + 10000*f.n, repeat('w', 100) \
       FROM d a, d b, d c, d e, d f";

#[test]
fn a_large_result_waits_and_can_be_left() {
    let shop = Shop::with(MANY);
    // The first page comes as soon as the server has it. In no order: a
    // server that sorts first is slow by itself.
    let started = Instant::now();
    let Ran::Rows(mut rows) = shop
        .server
        .run("SELECT words FROM big CROSS JOIN d")
        .unwrap()
    else {
        panic!("rows")
    };
    rows.fetch(0, 256).unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    drop(rows);
    let million = "SELECT big.id, d.n, words FROM big CROSS JOIN d ORDER BY big.id, d.n";
    let Ran::Rows(mut rows) = shop.server.run(million).unwrap() else {
        panic!("rows")
    };
    let first = rows.fetch(0, 256).unwrap();
    assert_eq!((first.rows(), rows.known_len()), (256, None));
    let on = rows.fetch(256, 256).unwrap();
    assert_eq!(cell(&on, 0, 0), "25");
    // Counted elsewhere, and the rows still open.
    assert_eq!(rows.count().unwrap(), 1_000_000);
    rows.pause();
    let far = rows.fetch(100_000, 10).unwrap();
    assert_eq!(cell(&far, 0, 0), "10000");
    let back = rows.fetch(0, 1).unwrap();
    assert_eq!(cell(&back, 0, 0), "0");
    drop(rows);
    // The connection answers the next thing, and as itself.
    let started = Instant::now();
    assert_eq!(shop.rows("SELECT 1")[0][0].as_deref(), Some("1"));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // Two columns of one name are counted too.
    let Ran::Rows(mut rows) = shop
        .server
        .run("SELECT a.n, b.n FROM big, d a, d b")
        .unwrap()
    else {
        panic!("rows")
    };
    rows.fetch(0, 1).unwrap();
    assert_eq!(rows.count().unwrap(), 10_000_000);
}

fn cell(page: &sequelizer_engine::result::Page, row: usize, column: usize) -> &str {
    match page.cell(row, column) {
        Some(sequelizer_engine::result::Cell::Text { text, .. }) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_statement_is_stopped_and_the_transaction_stays() {
    let shop = Shop::with("CREATE TABLE t (id INT PRIMARY KEY)");
    shop.run("BEGIN");
    assert_eq!(shop.server.transaction(), Transaction::Open);
    assert_eq!(shop.run("INSERT INTO t VALUES (1), (2)"), Some(2));
    let canceller = shop.server.canceller();
    let stopped =
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                canceller.cancel();
            });
            let started = Instant::now();
            let error = shop
            .server
            .run("SELECT count(*) FROM information_schema.COLUMNS a, information_schema.COLUMNS b, \
                  information_schema.COLUMNS c")
            .unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(5));
            error
        });
    assert!(stopped.interrupted(), "{stopped}");
    assert_eq!(shop.server.transaction(), Transaction::Open);
    assert_eq!(
        shop.rows("SELECT count(*) FROM t")[0][0].as_deref(),
        Some("2")
    );
    shop.run("ROLLBACK");
    assert_eq!(shop.server.transaction(), Transaction::Idle);
    assert_eq!(
        shop.rows("SELECT count(*) FROM t")[0][0].as_deref(),
        Some("0")
    );
}

/// A question's read is beside the person's own connection.
#[test]
fn a_read_beside_the_persons_is_stopped_too() {
    let shop = Shop::with("CREATE TABLE t (id INT PRIMARY KEY)");
    let canceller = shop.server.canceller();
    let started = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            canceller.cancel();
        });
        let read = shop.server.read_only_rows("SELECT sleep(20)", 10);
        assert!(read.is_err_and(|error| error.interrupted()));
    });
    assert!(started.elapsed() < Duration::from_secs(5));
    shop.server.read_only_rows("SELECT 1", 10).unwrap();
}

#[test]
fn a_deadlock_ends_the_transaction_and_it_is_known() {
    let shop = Shop::with(
        "CREATE TABLE t (id INT PRIMARY KEY, n INT);
         INSERT INTO t VALUES (1, 0), (2, 0)",
    );
    let other = connected(&shop.io, &options(&shop.name)).unwrap();
    let has_begun = |server: &sequelizer_mysql::MySql, id: u8| {
        server.run("BEGIN").map(drop).unwrap();
        let change = format!("UPDATE t SET n = n + 1 WHERE id = {id}");
        server.run(&change).map(drop).unwrap();
    };
    has_begun(&shop.server, 1);
    has_begun(&other, 2);
    // Each now waits on the other: the server ends one of the two.
    let (mine, theirs) = std::thread::scope(|scope| {
        let theirs = scope.spawn(|| {
            let ran = other.run("UPDATE t SET n = 5 WHERE id = 1").map(drop);
            (ran.is_ok(), other.transaction())
        });
        let ran = shop.server.run("UPDATE t SET n = 5 WHERE id = 2").map(drop);
        let mine = (ran.is_ok(), shop.server.transaction());
        if mine.0 {
            shop.run("ROLLBACK");
        }
        (mine, theirs.join().unwrap())
    });
    assert_ne!(mine.0, theirs.0, "one of them is ended");
    for (is_ok, transaction) in [mine, theirs] {
        let stands = if is_ok {
            Transaction::Open
        } else {
            Transaction::Idle
        };
        assert_eq!(transaction, stands);
    }
}

/// 80 MB from a statement that can't run again: it finishes, its rows are
/// counted, and only so many are kept.
#[test]
fn what_a_procedure_returns_is_kept_up_to_a_limit() {
    let shop = Shop::with(
        "CREATE PROCEDURE wide() BEGIN \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 142) \
         SELECT REPEAT('x', 4000) AS a FROM n CROSS JOIN n AS m; END",
    );
    let Ran::Rows(mut rows) = shop.server.run("CALL wide()").unwrap() else {
        panic!("rows");
    };
    assert_eq!(rows.known_len(), Some(20_164));
    let first = rows.fetch(0, 200).unwrap();
    assert_eq!(first.rows(), 200);
    let error = rows.fetch(19_000, 200).unwrap_err();
    assert!(error.to_string().contains("ran once"), "{error}");
    // What was kept is still here.
    assert_eq!(rows.fetch(0, 200).unwrap().rows(), 200);
    drop(rows);
    assert_eq!(shop.run("SET @a = 1"), None);
}

#[test]
fn a_procedure_and_other_statements_answer() {
    let shop = Shop::with(
        "CREATE TABLE t (id INT PRIMARY KEY);
         CREATE PROCEDURE p() BEGIN SELECT 1 AS a; SELECT 2 AS b UNION SELECT 3; END;
         INSERT INTO t VALUES (1)",
    );
    assert_eq!(shop.rows("CALL p()"), [[Some("1".to_owned())]]);
    assert_eq!(shop.rows("SHOW TABLES").len(), 1);
    assert_eq!(shop.run("SET @a = 1"), None);
    assert_eq!(shop.run(&format!("USE {}", shop.name)), None);
    let error = shop.server.run("USE mysql").unwrap_err();
    assert!(
        error.to_string().contains("connection of its own"),
        "{error}"
    );
    let error = shop.server.run("SELECT *\nFROM t WHER id").unwrap_err();
    assert_eq!(error.at(), Some(21), "{error}");
    let error = shop.server.run("SELECT nope FROM t").unwrap_err();
    assert_eq!(error.at(), Some(7), "{error}");
    let (columns, page) = shop.server.read_only_rows("SELECT id FROM t", 10).unwrap();
    assert_eq!((columns.len(), page.rows()), (1, 1));
    for sql in ["DELETE FROM t", "SELECT 1; SELECT 2", "SELECT 1 INTO @a"] {
        assert!(shop.server.read_only_rows(sql, 1).is_err(), "{sql}");
    }
}

#[test]
fn an_ended_connection_is_told() {
    let shop = Shop::with("");
    let mut ended = shop.server.ended();
    let id = shop.rows("SELECT CONNECTION_ID()")[0][0].clone().unwrap();
    let other = connected(&shop.io, &options(&shop.name)).unwrap();
    other.run(&format!("KILL {id}")).unwrap();
    let told = shop.io.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), ended.wait_for(|e| *e))
            .await
            .is_ok()
    });
    assert!(told);
    assert!(shop.server.run("SELECT 1").unwrap_err().lost());
    other.run(&format!("DROP DATABASE {}", shop.name)).unwrap();
}

/// Its socket, by its path. Encryption asked for is left out: only the
/// machine it is on can read a socket.
#[test]
fn a_socket_is_connected_to_by_its_path() {
    let shop = Shop::with("CREATE TABLE t (id INT PRIMARY KEY)");
    let path = std::env::temp_dir().join(format!("sqz-mysql-{}.sock", std::process::id()));
    let _inside = shop.io.enter();
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let serving = shop.io.spawn(async move {
        while let Ok((mut here, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut there = tokio::net::TcpStream::connect(("127.0.0.1", port()))
                    .await
                    .unwrap();
                tokio::io::copy_bidirectional(&mut here, &mut there)
                    .await
                    .ok();
            });
        }
    });
    let by_path = ConnectOptions {
        host: path.to_str().unwrap(),
        tls: Tls::VerifyFull,
        ..options(&shop.name)
    };
    let server = connected(&shop.io, &by_path).unwrap();
    assert!(matches!(server.run("SELECT 1").unwrap(), Ran::Rows(_)));
    drop(server);
    serving.abort();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        connected(&shop.io, &by_path).unwrap_err().connect_problem(),
        ConnectProblem::Unreachable
    );
}
