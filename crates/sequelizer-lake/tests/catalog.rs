//! What a lake says of itself: tables, rows, plans and history.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{open, shop};
use sequelizer_context::{Name, TableKind};
use sequelizer_engine::edit::{Applied, Edits, Refusal};
use sequelizer_engine::export::{Format, Kind};
use sequelizer_engine::filter::{Filter, Test};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::Cell;
use sequelizer_engine::rows::{Export, RowValue, TableQuery, key_of};
use sequelizer_engine::{ObjectKind, Shape};
use sequelizer_lake::history::{Did, Tidy, as_of_sql, changes_sql, restore_sql, undrop_sql};
use sequelizer_lake::table::{Target, row_key, statements};
use sequelizer_lake::{Lake, Ran};

fn count(lake: &Lake, sql: &str) -> u64 {
    match lake.run(sql).unwrap() {
        Ran::Rows(mut rows) => rows.count().unwrap(),
        Ran::Done { .. } => panic!("rows"),
    }
}

#[test]
fn the_explorer_the_catalog_and_the_page_agree() {
    let folder = shop();
    let lake = open(&folder);
    lake.run("CREATE MACRO sales.twice(x) AS x * 2").unwrap();
    let listing = lake.objects().unwrap();
    let sales = listing.schema("sales").unwrap();
    let names = |kind| -> Vec<String> {
        listing
            .of(sales, kind)
            .iter()
            .map(|o| o.name.to_string())
            .collect()
    };
    assert_eq!(names(ObjectKind::Table), ["customers", "orders"]);
    assert_eq!(names(ObjectKind::View), ["paid"]);
    assert_eq!(names(ObjectKind::Function), ["twice(x)"]);
    let orders = listing.get("sales", "orders", ObjectKind::Table).unwrap();
    assert_eq!(orders.rows, Some(10_000));
    assert!(orders.bytes.is_some_and(|bytes| bytes > 1_000));

    let catalog = lake.catalog().unwrap();
    let orders = catalog.get(&Name::new("sales", "orders")).unwrap();
    assert_eq!(orders.comment.as_deref(), Some("One row per order"));
    assert_eq!(orders.columns.len(), 6);
    assert_eq!(orders.columns[3].comment.as_deref(), Some("In euros"));
    let paid = catalog.get(&Name::new("sales", "paid")).unwrap();
    assert_eq!((paid.kind, paid.columns.len()), (TableKind::View, 6));

    let arrival = lake.arrival().unwrap();
    assert_eq!((arrival.tables, arrival.readable), (2, 2));
    assert_eq!(&*arrival.listed[0].name, "orders");

    let view = lake.object("sales", "paid", ObjectKind::View).unwrap();
    assert!(format!("{view:?}").contains("WHERE"), "{view:?}");
    let twice = lake
        .object("sales", "twice(x)", ObjectKind::Function)
        .unwrap();
    assert!(format!("{twice:?}").contains("x * 2"), "{twice:?}");
    assert_eq!(lake.views_mentioning("ORDERS").unwrap().len(), 1);
}

#[test]
fn the_fingerprint_changes_with_the_structure_only() {
    let folder = shop();
    let lake = open(&folder);
    let before = lake.fingerprint().unwrap();
    lake.run("DELETE FROM sales.orders WHERE id = 1").unwrap();
    assert_eq!(lake.fingerprint().unwrap(), before);
    lake.run("ALTER TABLE sales.orders ADD COLUMN note VARCHAR")
        .unwrap();
    assert_ne!(lake.fingerprint().unwrap(), before);
}

#[test]
fn a_table_is_read_with_its_partitions_and_written_again_as_sql() {
    let folder = shop();
    let lake = open(&folder);
    lake.run("ALTER TABLE sales.orders SET PARTITIONED BY (year(placed_at), status)")
        .unwrap();
    lake.run("INSERT INTO sales.orders SELECT * FROM sales.orders")
        .unwrap();
    let details = lake.table("sales", "orders").unwrap().unwrap();
    assert_eq!(details.about.shape, Shape::Partitioned);
    assert_eq!(details.columns.len(), 6);
    assert_eq!(details.columns[0].null_fraction, Some(0.0));
    assert_eq!(details.columns[2].null_fraction, None);
    let customers = lake.table("sales", "customers").unwrap().unwrap();
    assert!(!customers.columns[0].nullable);
    let whole = lake.whole_table("sales", "orders").unwrap().unwrap();
    let options = sequelizer_engine::DdlOptions::default();
    let ddl = sequelizer_lake::table::table_ddl("sales", "orders", &whole, options).text;
    assert!(
        ddl.contains("SET PARTITIONED BY (year(placed_at), status)"),
        "{ddl}"
    );
    assert!(ddl.contains("IS 'In euros'"), "{ddl}");
    let files = lake.files("sales", "orders").unwrap();
    assert!(files.count >= 5 && files.small == files.count, "{files:?}");
    assert!(files.listed[0].partition.is_some(), "{files:?}");
    assert_eq!(lake.table("sales", "nope").unwrap(), None);
    // What the script says makes the same table.
    lake.run("CREATE SCHEMA copy").unwrap();
    for statement in ddl
        .replace("sales.", "copy.")
        .split(";\n")
        .filter(|s| !s.trim().is_empty())
    {
        lake.run(statement).unwrap();
    }
    assert_eq!(
        lake.columns("copy", "orders").unwrap(),
        lake.columns("sales", "orders").unwrap()
    );
}

#[test]
fn a_tables_rows_page_filter_and_open_by_their_id() {
    let folder = shop();
    let lake = open(&folder);
    let key = row_key();
    let filters = [Filter {
        column: "status".into(),
        type_name: "VARCHAR".into(),
        test: Test::Equals("paid".into()),
    }];
    let query = TableQuery {
        schema: "sales",
        table: "orders",
        key: &key,
        filters: &filters,
        columns: None,
        members: &[],
        order: None,
    };
    let rows = lake.table_rows(&query, 100, false).unwrap();
    assert_eq!((rows.columns.len(), rows.first.rows()), (6, 100));
    assert_eq!(
        rows.first.cell(1, 0),
        Some(Cell::Text {
            text: "4",
            cut: false
        })
    );
    let last = key_of(&rows.first, 99, &rows.key_at).unwrap();
    let next = lake.table_page(&query, Some(&last), 0, 100, 10).unwrap();
    assert_eq!(
        next.cell(0, 0),
        Some(Cell::Text {
            text: "400",
            cut: false
        })
    );
    let skipped = lake.table_page(&query, None, 100, 100, 10).unwrap();
    assert_eq!(skipped, next);
    let newest = lake.table_rows(&query, 1, true).unwrap();
    assert_eq!(
        newest.first.cell(0, 0),
        Some(Cell::Text {
            text: "9996",
            cut: false
        })
    );
    assert_eq!(lake.count_table(&query).unwrap(), 2_500);
    assert!(lake.plan_rows(&query).unwrap().rows > 0);
    assert_eq!(
        lake.row_value(&query, &last, "tags").unwrap(),
        RowValue::Text("[a, b]".into())
    );
    assert_eq!(
        lake.row_value(&query, &["999999".into()], "tags").unwrap(),
        RowValue::Gone
    );
    let columns = [("id".into(), Kind::Number), ("status".into(), Kind::Text)];
    let part = lake
        .export_part(&query, None, 2, &columns, Export::Text(Format::ALL[0]))
        .unwrap();
    assert!(
        part.text.starts_with("id,status\n0,paid\n4,paid"),
        "{}",
        part.text
    );
    assert_eq!(part.next.as_deref(), Some(&["4".into()][..]));
}

#[test]
fn edits_are_kept_together_or_not_at_all() {
    let folder = shop();
    let lake = open(&folder);
    let target = Target {
        schema: "sales",
        table: "orders",
        key: &row_key(),
        types: &[("status", "VARCHAR"), ("total", "DECIMAL(10,2)")],
    };
    let mut edits = Edits::default();
    edits.set(&["5"], "status", Some("sent"), Some("it's lost"));
    edits.toggle_delete(&["6"]);
    let made = statements(&target, &edits).unwrap();
    assert_eq!(lake.apply_edits(&made).unwrap(), Applied::Done { rows: 2 });
    assert_eq!(
        count(&lake, "FROM sales.orders WHERE status = 'it''s lost'"),
        1
    );
    // The same again: the row no longer holds what was seen.
    let Applied::Refused(refused) = lake.apply_edits(&made).unwrap() else {
        panic!("a row that changed");
    };
    assert_eq!(refused, Refusal::Stale { statement: 0 });
    assert_eq!(count(&lake, "FROM sales.orders"), 9_999);
    lake.run("BEGIN").unwrap();
    assert_eq!(
        lake.apply_edits(&made).unwrap(),
        Applied::Refused(Refusal::InTransaction)
    );
}

#[test]
fn a_plan_says_what_is_read_and_timing_a_change_undoes_it() {
    let folder = shop();
    let lake = open(&folder);
    let sql = "SELECT status, count(*) FROM sales.orders WHERE id > 10 GROUP BY 1";
    let plan = lake.explain(sql, Explain::Plan).unwrap();
    assert!(
        plan.steps
            .iter()
            .any(|s| s.target.as_deref() == Some("sales.orders")),
        "{plan:?}"
    );
    let timed = lake.explain(sql, Explain::Run).unwrap();
    assert!(
        timed.execution_ms.is_some() && timed.steps[0].actual.is_some(),
        "{timed:?}"
    );
    let change = "DELETE FROM sales.orders WHERE id < 100";
    assert!(lake.explain(change, Explain::Plan).unwrap().writes);
    // What rides along behind the first is neither planned nor run.
    let both = format!("{sql}; {change}; SELECT 1");
    lake.explain(&both, Explain::Plan).unwrap_err();
    lake.explain(&both, Explain::Run).unwrap_err();
    lake.explain(&format!("{sql};"), Explain::Plan).unwrap();
    lake.explain(change, Explain::Run).unwrap();
    assert_eq!(count(&lake, "FROM sales.orders"), 10_000);
    lake.run("BEGIN").unwrap();
    lake.explain(change, Explain::Run).unwrap_err();
    lake.explain(sql, Explain::Run).unwrap();
    let wrong = lake
        .explain("SELECT nope FROM sales.orders", Explain::Plan)
        .unwrap_err();
    assert_eq!(wrong.failure().unwrap().at, Some(7));
}

#[test]
fn history_tells_who_did_what_and_any_of_it_can_be_read_again() {
    let folder = shop();
    let lake = open(&folder);
    let before = lake.snapshots(None, None, 1).unwrap()[0].id;
    lake.run("BEGIN").unwrap();
    lake.run("CALL shop.set_commit_message('ana', 'Tests out')")
        .unwrap();
    lake.run("DELETE FROM sales.orders WHERE id < 10").unwrap();
    lake.run("COMMIT").unwrap();
    let newest = lake.snapshots(None, None, 50).unwrap();
    let last = &newest[0];
    assert_eq!(last.author.as_deref(), Some("ana"));
    assert_eq!(last.message.as_deref(), Some("Tests out"));
    assert_eq!(last.changes[0].did, Did::Deleted, "{last:?}");
    assert_eq!(&*last.changes[0].what, "sales.orders");
    assert!(last.at_ms > 1_700_000_000_000);
    let of_customers = lake
        .snapshots(Some(("sales", "customers")), None, 50)
        .unwrap();
    assert!(
        of_customers.len() >= 2 && of_customers.len() < newest.len(),
        "{of_customers:?}"
    );
    assert!(
        lake.snapshots(None, Some(last.id), 50)
            .unwrap()
            .iter()
            .all(|s| s.id < last.id)
    );

    assert_eq!(
        count(
            &lake,
            &as_of_sql("sales", "orders", before).replace("LIMIT 100", "")
        ),
        10_000
    );
    assert_eq!(
        count(
            &lake,
            &changes_sql("shop", "sales", "orders", before, last.id)
        ),
        10
    );
    for statement in restore_sql("sales", "orders", before).split_inclusive(';') {
        lake.run(statement).unwrap();
    }
    assert_eq!(count(&lake, "FROM sales.orders"), 10_000);
}

#[test]
fn a_dropped_table_is_said_to_be_gone_and_comes_back() {
    let folder = shop();
    let lake = open(&folder);
    lake.run("DROP TABLE sales.customers").unwrap();
    let last = lake.snapshots(None, None, 1).unwrap().remove(0);
    let change = &last.changes[0];
    assert_eq!((change.did, change.there), (Did::Dropped, false));
    let (schema, name) = change.table.clone().unwrap();
    assert_eq!((&*schema, &*name), ("sales", "customers"));
    lake.run(&undrop_sql(&schema, &name, last.id - 1)).unwrap();
    assert_eq!(count(&lake, "FROM sales.customers"), 100);
    // Its history goes on, and its name is a table again.
    let after = lake.snapshots(None, None, 2).unwrap();
    assert!(after.iter().flat_map(|s| &s.changes).all(|c| c.there));
}

#[test]
fn upkeep_is_told_and_every_job_runs() {
    let folder = shop();
    let lake = open(&folder);
    lake.run("INSERT INTO sales.orders SELECT * FROM sales.orders")
        .unwrap();
    let upkeep = lake.upkeep().unwrap();
    assert!(
        upkeep.snapshots > 3 && upkeep.small_files >= 2,
        "{upkeep:?}"
    );
    assert!(upkeep.data_path.ends_with("files/"), "{upkeep:?}");
    for tidy in Tidy::ALL {
        lake.run(&tidy.sql("shop")).unwrap();
    }
    assert!(lake.upkeep().unwrap().small_files < upkeep.small_files);
}

#[test]
fn a_profile_shows_what_columns_hold() {
    let folder = shop();
    let lake = open(&folder);
    let profile = lake.profile("sales", "orders").unwrap();
    let status = &profile.columns[2];
    assert!((status.null_fraction - 0.25).abs() < 0.01, "{status:?}");
    assert_eq!(status.common.len(), 3);
    assert!(matches!(
        profile.columns[0].spread,
        sequelizer_engine::profile::Spread::Numbers(ref bounds) if bounds.len() == 21
    ));
    let figures = lake
        .column_stats(&[(Name::new("sales", "orders"), vec!["total".into()])])
        .unwrap();
    let total = &figures[&Name::new("sales", "orders")]["total"];
    assert_eq!((total.low, total.high), (Some(0.0), Some(99.9)));
    assert_eq!(
        lake.common_values("sales", "orders", "status")
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_catalog_in_a_file_says_its_size_and_that_nobody_waits_for_it() {
    let folder = shop();
    let lake = open(&folder);
    assert!(!lake.is_on_server());
    // What a server would be asked is never sent.
    let now = lake.catalog_now("not a statement").unwrap();
    assert!(now.server.is_none() && now.parts.is_empty());
    assert_eq!(
        now.bytes,
        std::fs::metadata(folder.catalog()).unwrap().len()
    );
    assert_eq!(lake.trouble("not a statement").unwrap(), None);
}
