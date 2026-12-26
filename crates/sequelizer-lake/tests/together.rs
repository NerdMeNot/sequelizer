//! Sessions open on one lake at the same time.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{Folder, open, shop};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiScope, Marked, Personal};
use sequelizer_lake::{Address, AiLake, Catalog, Lake, Opening, Ran, Reading, Storage};

fn count(lake: &Lake) -> u64 {
    match lake.run("FROM sales.orders").unwrap() {
        Ran::Rows(mut rows) => rows.count().unwrap(),
        Ran::Done { .. } => panic!("rows"),
    }
}

#[test]
fn windows_on_one_file_see_each_others_changes() {
    let folder = shop();
    let (one, two) = (open(&folder), open(&folder));
    one.run("DELETE FROM sales.orders WHERE id < 10").unwrap();
    assert_eq!(count(&two), 9_990);
    // Each has its own transaction.
    two.run("BEGIN").unwrap();
    two.run("DELETE FROM sales.orders").unwrap();
    assert_eq!(count(&one), 9_990);
    two.run("ROLLBACK").unwrap();
    drop(one);
    assert_eq!(count(&two), 9_990);
    drop(two);
    assert_eq!(count(&open(&folder)), 9_990);
}

/// A catalog just made is the same file afterwards, though a link leads to
/// its folder (as `/tmp` is one on a Mac): opened twice, not in two
/// `DuckDB`s.
#[test]
fn a_lake_just_made_is_opened_again_as_the_same_one() {
    let folder = Folder::new();
    let linked = folder.path().join("linked");
    std::fs::create_dir(folder.path().join("real")).unwrap();
    std::os::unix::fs::symlink(folder.path().join("real"), &linked).unwrap();
    let path = linked.join("new.ducklake").to_string_lossy().into_owned();
    let files = folder.path().join("files").to_string_lossy().into_owned();
    let address = Address {
        catalog: Catalog::DuckDb { path: &path },
        storage: Storage::Plain,
    };
    let making = Opening {
        make: Some(&files),
        ..Opening::default()
    };
    let one = Lake::open(&address, making).unwrap();
    let two = Lake::open(&address, Opening::default()).unwrap();
    one.run("CREATE SCHEMA sales").unwrap();
    one.run("CREATE TABLE sales.orders AS SELECT 1 AS id")
        .unwrap();
    assert_eq!(count(&two), 1);
    one.run("INSERT INTO sales.orders VALUES (2)").unwrap();
    assert_eq!(count(&two), 2);
}

#[test]
fn the_ai_reads_the_lake_as_it_is_while_a_window_changes_it() {
    let folder = shop();
    let person = open(&folder);
    let path = folder.catalog();
    let address = Address {
        catalog: Catalog::DuckDb { path: &path },
        storage: Storage::Plain,
    };
    let reading = Reading {
        access: AiAccess::Read,
        scope: AiScope::everything(),
        limits: Limits::default(),
        personal: (Personal::Sent, Marked::default()),
    };
    let ai = AiLake::open(&address).unwrap();
    let counted = |ai: &AiLake| {
        let rows = ai
            .read("SELECT count(*) FROM shop.sales.orders", &reading)
            .unwrap();
        rows.rows[0][0].as_deref().map(str::to_owned)
    };
    assert_eq!(counted(&ai).as_deref(), Some("10000"));
    assert!(!ai.is_old().unwrap());
    person
        .run("DELETE FROM sales.orders WHERE id < 10")
        .unwrap();
    assert!(ai.is_old().unwrap());
    let ai = AiLake::open(&address).unwrap();
    assert_eq!(counted(&ai).as_deref(), Some("9990"));
}

#[test]
fn a_question_reads_and_can_never_write() {
    let folder = shop();
    let lake = open(&folder);
    let (columns, rows) = lake
        .read_only_rows("SELECT id FROM sales.orders ORDER BY id;", 3)
        .unwrap();
    assert_eq!((columns.len(), rows.rows()), (1, 3));
    for sql in [
        "DELETE FROM sales.orders",
        "WITH x AS (DELETE FROM sales.orders RETURNING *) SELECT * FROM x",
        "SELECT 1; COMMIT; DELETE FROM sales.orders",
        "SELECT 1); COMMIT; DELETE FROM sales.orders; SELECT * FROM (SELECT 1",
        "SELECT * FROM ducklake_expire_snapshots('shop', older_than => now())",
        "SELECT * FROM ducklake_merge_adjacent_files('shop')",
    ] {
        lake.read_only_rows(sql, 3).expect_err(sql);
    }
    assert_eq!(count(&lake), 10_000);
    assert!(lake.snapshots(None, None, 99).unwrap().len() > 3);
    lake.run("BEGIN").unwrap();
    lake.read_only_rows("SELECT 1", 3).unwrap();
    assert!(lake.transaction().is_open());
}
