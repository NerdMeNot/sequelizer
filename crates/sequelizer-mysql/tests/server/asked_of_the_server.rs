//! What only a server tells: its sessions, who waits on whom, where the
//! time goes, and what would make it faster.

use std::time::{Duration, Instant};

use crate::common::{Shop, options};
use sequelizer_engine::health::{Statement, Statements};
use sequelizer_engine::optimise::{Same, Trial, TrialStep, What, check, findings};
use sequelizer_engine::sessions::{Session, State};
use sequelizer_mysql::MySql;
use sequelizer_mysql::optimise::change_sql;

fn another(shop: &Shop) -> MySql {
    MySql::connect(shop.io.handle(), &options(&shop.name), &mut |_| ()).unwrap()
}

#[test]
fn a_wait_is_seen_with_whom_it_waits_on() {
    let shop = Shop::with(
        "CREATE TABLE t (id INT PRIMARY KEY, n INT);
         CREATE TABLE u (id INT PRIMARY KEY);
         INSERT INTO t VALUES (1, 1)",
    );
    let (first, second) = (another(&shop), another(&shop));
    first.run("BEGIN").map(drop).unwrap();
    first.run("UPDATE t SET n = 2").map(drop).unwrap();
    let canceller = second.canceller();
    let waiting = std::thread::spawn(move || {
        second
            .run("UPDATE t SET n = 3 /* waits */")
            .map(drop)
            .is_err()
    });
    // Other tests' sessions wait on this server too.
    let is_ours = |s: &&Session| {
        let waits = s.query.as_deref().is_some_and(|sql| sql.contains("waits"));
        waits && !s.blocked_by.is_empty()
    };
    let started = Instant::now();
    let now = loop {
        let now = shop.server.now().unwrap();
        if now.activity.sessions.iter().find(is_ours).is_some()
            || started.elapsed() > Duration::from_secs(8)
        {
            break now;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let sessions = &now.activity.sessions;
    let waiter = sessions.iter().find(is_ours).unwrap();
    assert!(waiter.waiting.is_some());
    let by = now.activity.session(waiter.blocked_by[0]).unwrap();
    assert_eq!(by.state, State::IdleInTransaction);
    assert!(
        by.transaction_for.unwrap() < Duration::from_secs(60),
        "{by:?}"
    );
    assert!(now.activity.sees_all && now.activity.max > 0 && now.activity.total > 2);
    assert!(now.from_memory.unwrap() > 1.0 && now.at > 1_700_000_000);
    assert!(now.upstream.is_none() && now.login.contains('@'));

    std::thread::sleep(Duration::from_millis(1_100));
    let tables = [("main", "u"), ("main", "t")];
    let held = shop
        .server
        .held(&tables, Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert_eq!((&*held.table, held.waiting, held.open), ("t", 1, true));
    assert!(
        shop.server
            .held(&tables[..1], Duration::ZERO)
            .unwrap()
            .is_none()
    );
    assert!(shop.server.trouble(Duration::from_secs(1)).unwrap().waiting >= 1);
    canceller.cancel();
    assert!(waiting.join().unwrap());
    first.run("ROLLBACK").map(drop).unwrap();
    let idle = shop.server.now().unwrap();
    assert_eq!(idle.activity.sessions.iter().find(is_ours), None);
}

/// These servers live through many runs, and their list of statements fills
/// up: a full one is emptied, or nothing new would be in it, and so is one
/// that would fill while the tests run. False where a full one doesn't say
/// that it misses more.
fn has_room(shop: &Shop) -> bool {
    let missed = || match shop.server.health().map(|health| health.statements) {
        Ok(Statements::Ready(totals)) => Some(totals.missed),
        _ => None,
    };
    let emptied = || {
        let empty = "TRUNCATE TABLE performance_schema.events_statements_summary_by_digest";
        shop.server.run(empty).is_ok()
    };
    match missed() {
        None => false,
        Some(0) => {
            let nearly = "SELECT COUNT(*) * 2 > @@performance_schema_digests_size \
                          FROM performance_schema.events_statements_summary_by_digest";
            shop.rows(nearly) != [[Some("1".to_owned())]] || emptied()
        }
        Some(before) => {
            shop.rows("SELECT 'a statement the list has no room for'");
            let counted = missed().is_some_and(|after| after >= before);
            counted && emptied()
        }
    }
}

#[test]
fn an_index_is_found_tried_and_leaves_nothing() {
    let shop = Shop::with(
        "CREATE TABLE people (id INT PRIMARY KEY AUTO_INCREMENT, city VARCHAR(50));
         CREATE TABLE visits (id INT PRIMARY KEY AUTO_INCREMENT, person_id INT NOT NULL,
           code VARCHAR(40) NOT NULL, at DATETIME NOT NULL, note TEXT,
           twice INT AS (person_id * 2) STORED, KEY at_day (at));
         INSERT INTO people (city) VALUES ('Oslo'), ('Rome');
         INSERT INTO visits (person_id, code, at, note)
           WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 900)
           SELECT a.i % 300, CONCAT('c', a.i % 450, '-', b.i % 20), '2026-01-01' + INTERVAL a.i HOUR, 'x'
           FROM n a JOIN n b ON b.i <= 20;
         ANALYZE TABLE visits, people",
    );
    assert!(has_room(&shop), "what the list missed is counted");
    let sql = |n: usize| format!("SELECT COUNT(*) FROM visits v WHERE v.code = 'c{n}-3'");
    for n in 0..30 {
        shop.rows(&sql(n));
        shop.rows(&format!(
            "SELECT id FROM visits WHERE DATE(at) = '2026-01-{:02}' AND person_id IN ({n}, 2, 3) LIMIT 5",
            n % 28 + 1
        ));
    }
    let health = shop.server.health().unwrap();
    let Statements::Ready(totals) = &health.statements else {
        panic!("performance_schema is on in these servers: {health:?}")
    };
    let same = |s: &&Statement| s.query.contains("v.code = $1");
    let one = totals.statements.iter().find(same).unwrap();
    assert_eq!(one.calls, 30, "{one:?}");
    assert_eq!(totals.missed, 0);
    assert!(totals.all.calls >= 60 && totals.reset.unwrap() <= health.at);

    let facts = shop
        .server
        .optimise(&totals.statements, 3_600.0, totals.all.total_ms)
        .unwrap();
    let query = facts.query(one.id).unwrap();
    assert!(
        query.scans[0].whole && query.scans[0].kept < 100.0,
        "{query:#?}"
    );
    let found = check(&facts);
    let index = found
        .iter()
        .find(|f| matches!(&f.what, What::Index(i) if &*i.columns[0].column == "code"))
        .unwrap_or_else(|| panic!("{found:#?}"));
    assert_eq!(
        change_sql(index).unwrap(),
        "CREATE INDEX visits_code_idx\nON visits (code);"
    );
    let by_day = |s: &&Statement| s.query.to_lowercase().contains("(at) = $1");
    let hidden = totals.statements.iter().find(by_day);
    let hidden = facts.query(hidden.unwrap().id).unwrap();
    assert!(!hidden.scans.is_empty(), "{hidden:#?}");
    assert_eq!(&*hidden.scans[0].hidden[0].column, "at", "{hidden:#?}");
    assert!(findings(&facts).len() <= found.len());

    let What::Index(wanted) = &index.what else {
        panic!()
    };
    let own = another(&shop);
    let trial = Trial {
        schema: index.schema.clone(),
        table: index.table.clone(),
        index: wanted.clone(),
        query: query.clone(),
        others: vec![hidden.clone()],
    };
    let mut steps = 0;
    let tried = own
        .try_index(
            &trial,
            &mut |step| steps += usize::from(step != TrialStep::Undoing),
            &|| false,
        )
        .unwrap();
    assert_eq!(
        (tried.rows, tried.used),
        (18_000, tried.after.len()),
        "{tried:#?}"
    );
    assert!(steps > 6);
    let middle = sequelizer_engine::optimise::median;
    assert!(middle(&tried.after) < middle(&tried.before), "{tried:#?}");
    let left = "SELECT COUNT(*) FROM information_schema.STATISTICS \
                WHERE TABLE_SCHEMA = DATABASE() AND INDEX_NAME = 'visits_code_idx'";
    assert_eq!(shop.rows(left)[0][0].as_deref(), Some("0"));
    assert!(own.try_index(&trial, &mut |_| (), &|| true).is_err());

    let same = own
        .compare_rewrite(
            query,
            "SELECT COUNT(v.id) FROM visits AS v WHERE $1 = v.code",
        )
        .unwrap();
    assert!(
        same.len() > 3 && same.iter().all(|c| c.same == Same::Yes),
        "{same:?}"
    );
    let other = own
        .compare_rewrite(query, "SELECT COUNT(*) + 1 FROM visits WHERE code = $1")
        .unwrap();
    assert!(other.iter().all(|c| matches!(c.same, Same::No { .. })));
    assert!(own.compare_rewrite(query, "SELECT SLEEP(1)").is_err());
}
