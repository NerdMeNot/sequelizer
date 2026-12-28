//! A plain `DuckDB` file: its keys, its rows found again after they
//! moved, imports held to its rules, and what the AI can't do in it.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test helper that fails is a failed test"
)]

mod common;

use common::{Folder, open, shop};
use sequelizer_engine::edit::{Applied, Edits, Refusal};
use sequelizer_engine::import::{Imported, Record};
use sequelizer_engine::result::{Cell, Limits};
use sequelizer_engine::rows::{Order, TableQuery, key_of};
use sequelizer_engine::{
    AiAccess, AiScope, ConnectProblem, ConstraintKind, Engine, Marked, MarkedColumn, ObjectDetails,
    ObjectKind, Personal, TypeShape,
};
use sequelizer_lake::drafted::Finish;
use sequelizer_lake::import::{Column, Plan};
use sequelizer_lake::table::{Table, Target, statements, table_ddl};
use sequelizer_lake::{AiLake, Lake, Ran, Reading, Storage};

fn path(folder: &Folder) -> String {
    folder
        .path()
        .join("shop.duckdb")
        .to_string_lossy()
        .into_owned()
}

/// Customers with a key, orders that point at them, and notes with none.
fn made() -> (Folder, Lake) {
    let folder = Folder::new();
    let file = Lake::open_file(&path(&folder), true).unwrap();
    for sql in [
        "CREATE SCHEMA sales",
        "CREATE SEQUENCE sales.order_ids START 10001",
        "CREATE TYPE sales.state AS ENUM ('paid', 'sent', 'refunded')",
        "CREATE TABLE sales.customers (id INTEGER PRIMARY KEY, name VARCHAR NOT NULL, \
         email VARCHAR UNIQUE, CHECK (id >= 0))",
        "INSERT INTO sales.customers SELECT i, 'Customer ' || i, 'c' || i || '@example.com' \
         FROM range(100) t(i)",
        "CREATE TABLE sales.orders (id BIGINT PRIMARY KEY DEFAULT nextval('sales.order_ids'), \
         customer_id INTEGER REFERENCES sales.customers(id), status VARCHAR, \
         total DECIMAL(10,2), placed_at TIMESTAMP, \
         gross DECIMAL(12,2) GENERATED ALWAYS AS (total * 1.2))",
        "INSERT INTO sales.orders (id, customer_id, status, total, placed_at) SELECT i, i % 100, \
         CASE i % 4 WHEN 0 THEN 'paid' WHEN 1 THEN 'sent' WHEN 2 THEN 'refunded' END, \
         (i % 1000) / 10, TIMESTAMP '2025-01-01' + INTERVAL (i) MINUTE FROM range(10000) t(i)",
        "CREATE INDEX orders_by_customer ON sales.orders (customer_id)",
        "CREATE TABLE notes AS SELECT i AS n, 'note ' || i AS body FROM range(300000) t(i)",
        "COMMENT ON TABLE sales.orders IS 'One row per order'",
        "CREATE VIEW sales.paid AS SELECT * FROM sales.orders WHERE status = 'paid'",
    ] {
        file.run(sql)
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }
    (folder, file)
}

fn whole(file: &Lake, schema: &str, table: &str) -> Table {
    file.whole_table(schema, table).unwrap().unwrap()
}

fn one(file: &Lake, sql: &str) -> Option<String> {
    let (_, page) = file.read_only_rows(sql, 1).unwrap();
    match page.cell(0, 0) {
        Some(Cell::Text { text, .. }) => Some(text.to_owned()),
        _ => None,
    }
}

#[test]
fn a_file_is_opened_only_where_there_is_one_unless_made() {
    let folder = Folder::new();
    let path = path(&folder);
    let error = Lake::open_file(&path, false).unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::NoFile);
    assert!(!std::path::Path::new(&path).exists());
    std::fs::write(&path, "id,name\n1,a\n".repeat(2000)).unwrap();
    let error = Lake::open_file(&path, false).unwrap_err();
    assert_eq!(
        error.connect_problem(),
        ConnectProblem::NotThatFile,
        "{error}"
    );
    std::fs::remove_file(&path).unwrap();
    let file = Lake::open_file(&path, true).unwrap();
    assert_eq!((file.engine(), file.alias()), (Engine::DuckDb, "shop"));
    assert!(file.capabilities().keys && !file.capabilities().snapshots);
    assert!(file.version().major >= 2, "{:?}", file.version());
}

#[test]
fn a_lakes_catalog_and_a_file_are_never_open_as_both() {
    let folder = shop();
    let lake = open(&folder);
    let error = Lake::open_file(&folder.catalog(), false).unwrap_err();
    assert_eq!(error.connect_problem(), ConnectProblem::HeldElsewhere);
    drop(lake);
    let file = Lake::open_file(&folder.catalog(), false).unwrap();
    drop(file);
    open(&folder);
}

#[test]
fn keys_indexes_and_what_points_where_are_read() {
    let (_folder, file) = made();
    let orders = whole(&file, "sales", "orders");
    let kinds: Vec<ConstraintKind> = orders.details.constraints.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [ConstraintKind::PrimaryKey, ConstraintKind::ForeignKey]
    );
    let points = &orders.details.points_to[0];
    assert_eq!(
        (&*points.other_schema, &*points.other_name),
        ("sales", "customers")
    );
    assert_eq!(
        (&*points.columns[0], &*points.other_columns[0]),
        ("customer_id", "id")
    );
    assert!(points.indexed);
    assert_eq!(orders.details.indexes.len(), 2, "its key's, and one made");
    assert!(orders.details.about.heap_bytes > 0 || orders.details.about.rows == Some(10_000));
    let gross = orders.details.columns.last().unwrap();
    assert!(!gross.editable(), "worked out from another");
    let customers = whole(&file, "sales", "customers");
    assert_eq!(&*customers.details.pointed_from[0].other_name, "orders");
    assert_eq!(&*customers.details.pointed_from[0].columns[0], "id");
    let catalog = file.catalog().unwrap();
    let known = catalog.exact("sales", "orders").unwrap();
    assert_eq!(&*known.references[0].target.table, "customers");
    let kinds = |kind| {
        let listing = file.objects().unwrap();
        listing.objects().iter().filter(|o| o.kind == kind).count()
    };
    assert_eq!(kinds(ObjectKind::Table), 3);
    assert_eq!(
        (kinds(ObjectKind::Sequence), kinds(ObjectKind::Type)),
        (1, 1)
    );
    let state = file.object("sales", "state", ObjectKind::Type).unwrap();
    assert!(
        matches!(&state, Some(ObjectDetails::Type(t)) if matches!(&t.shape, TypeShape::Enum(v) if v.len() == 3)),
        "{state:?}"
    );
    let ids = file
        .object("sales", "order_ids", ObjectKind::Sequence)
        .unwrap();
    assert!(
        matches!(&ids, Some(ObjectDetails::Sequences(all)) if all[0].column.as_deref() == Some("orders.id")),
        "{ids:?}"
    );
    assert_eq!(kinds(ObjectKind::Index), 1);
    let index = file
        .object("sales", "orders_by_customer", ObjectKind::Index)
        .unwrap();
    assert!(
        matches!(&index, Some(ObjectDetails::Index(i))
            if &*i.on == "orders" && i.index.definition.contains("customer_id")),
        "{index:?}"
    );
    file.profile("sales", "orders").unwrap();
    assert!(file.arrival().unwrap().bytes > 0);
}

#[test]
fn its_script_makes_the_same_table() {
    let (_folder, file) = made();
    let before = whole(&file, "sales", "orders");
    let options = sequelizer_engine::DdlOptions::default();
    let ddl = table_ddl("sales", "orders", &before, options).text;
    file.run("DROP VIEW sales.paid").unwrap();
    file.run("DROP TABLE sales.orders").unwrap();
    for statement in ddl.split(";\n").filter(|s| !s.trim().is_empty()) {
        file.run(statement)
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
    let after = whole(&file, "sales", "orders");
    assert_eq!(after.details.columns, before.details.columns, "{ddl}");
    assert_eq!(
        after.details.constraints, before.details.constraints,
        "{ddl}"
    );
    assert_eq!(
        after.details.indexes.len(),
        before.details.indexes.len(),
        "{ddl}"
    );
}

#[test]
fn the_fingerprint_changes_with_the_structure_only() {
    let (_folder, file) = made();
    let mut last = file.fingerprint().unwrap();
    file.run("DELETE FROM sales.orders WHERE id < 100").unwrap();
    assert_eq!(file.fingerprint().unwrap(), last);
    for sql in [
        "ALTER TABLE notes ADD COLUMN extra INTEGER",
        "COMMENT ON COLUMN notes.n IS 'A number'",
        "CREATE INDEX by_n ON notes (n)",
        "CREATE VIEW few AS SELECT 1 AS a",
    ] {
        file.run(sql).unwrap();
        let now = file.fingerprint().unwrap();
        assert_ne!(now, last, "{sql}");
        last = now;
    }
}

/// Reads `table` from `start` and gives the key of the row whose first
/// column says `wanted`.
fn key_at(file: &Lake, table: &Table, (schema, name): (&str, &str), wanted: &str) -> Vec<Box<str>> {
    let key = table.key.as_ref().unwrap();
    let query = TableQuery {
        schema,
        table: name,
        key,
        filters: &[],
        columns: None,
        members: &[],
        order: None,
    };
    let first = file.table_rows(&query, 256, false).unwrap();
    let skip = wanted.parse().unwrap();
    let page = file.table_page(&query, None, skip, skip, 1).unwrap();
    assert!(matches!(page.cell(0, 0), Some(Cell::Text { text, .. }) if text == wanted));
    let key = key_of(&page, 0, &first.key_at).unwrap();
    // The next page starts just past it.
    let next = file.table_page(&query, Some(&key), 0, skip + 1, 1).unwrap();
    let after = (skip + 1).to_string();
    assert!(matches!(next.cell(0, 0), Some(Cell::Text { text, .. }) if *text == *after));
    key.to_vec()
}

fn delete(file: &Lake, table: &Table, (schema, name): (&str, &str), key: &[Box<str>]) -> Applied {
    let key: Vec<&str> = key.iter().map(|part| &**part).collect();
    let mut edits = Edits::default();
    edits.toggle_delete(&key);
    let target = Target {
        schema,
        table: name,
        key: table.key.as_ref().unwrap(),
        types: &[],
    };
    file.apply_edits(&statements(&target, &edits).unwrap())
        .unwrap()
}

/// Rows in a column's order: by its values, not by the text a page shows,
/// and by their key where it is the same, so no row is on two pages.
#[test]
fn rows_come_in_a_columns_order() {
    let (_folder, file) = made();
    file.run("CREATE TABLE sales (id INTEGER, amount INTEGER)")
        .unwrap();
    file.run("INSERT INTO sales VALUES (1, 9), (2, 100), (3, 10), (4, 9)")
        .unwrap();
    let table = whole(&file, "main", "sales");
    let key = table.key.unwrap();
    let by = |column: &str, descending| Order {
        column: column.into(),
        descending,
    };
    for (order, ids) in [
        (by("amount", false), "1432"),
        (by("amount", true), "2314"),
        (by("id", true), "4321"),
    ] {
        let query = TableQuery {
            schema: "main",
            table: "sales",
            key: &key,
            filters: &[],
            columns: None,
            members: &[],
            order: Some(&order),
        };
        let first = file.table_rows(&query, 2, false).unwrap().first;
        let next = file.table_page(&query, None, 2, 2, 2).unwrap();
        let read = [(&first, 0), (&first, 1), (&next, 0), (&next, 1)];
        let read: String = read
            .iter()
            .map(|(page, row)| match page.cell(*row, 0) {
                Some(Cell::Text { text, .. }) => text,
                _ => "-",
            })
            .collect();
        assert_eq!(read, ids, "{order:?}");
    }
}

/// Once rows are deleted and the file tidied, a `rowid` belongs to another
/// row: an edit made before must never reach that one.
#[test]
fn an_edit_never_reaches_a_row_that_took_anothers_place() {
    let (_folder, file) = made();
    let notes = whole(&file, "main", "notes");
    let key = key_at(&file, &notes, ("main", "notes"), "250000");
    file.run("DELETE FROM notes WHERE n < 200000").unwrap();
    file.run("CHECKPOINT").unwrap();
    file.run("CHECKPOINT").unwrap();
    let there = |n: &str| one(&file, &format!("SELECT count(*) FROM notes WHERE n = {n}"));
    let moved = one(&file, "SELECT rowid FROM notes WHERE n = 250000");
    assert_ne!(moved.as_deref(), Some(&*key[0]), "or this proves nothing");
    let applied = delete(&file, &notes, ("main", "notes"), &key);
    assert_eq!(applied, Applied::Refused(Refusal::Stale { statement: 0 }));
    assert_eq!(
        one(&file, "SELECT count(*) FROM notes").as_deref(),
        Some("100000")
    );
    // Read again, it is found.
    let key = {
        let id = moved.unwrap();
        let hash = one(&file, "SELECT hash(t) FROM notes t WHERE n = 250000").unwrap();
        vec![Box::from(id), Box::from(hash)]
    };
    let applied = delete(&file, &notes, ("main", "notes"), &key);
    assert_eq!(applied, Applied::Done { rows: 1 });
    assert_eq!(there("250000").as_deref(), Some("0"));
}

#[test]
fn a_table_with_a_key_is_read_and_changed_by_it() {
    let (_folder, file) = made();
    let customers = whole(&file, "sales", "customers");
    let key = key_at(&file, &customers, ("sales", "customers"), "42");
    assert_eq!(key, ["42".into()]);
    let mut edits = Edits::default();
    edits.set(&["42"], "name", Some("Customer 42"), Some("Ada"));
    let target = Target {
        schema: "sales",
        table: "customers",
        key: customers.key.as_ref().unwrap(),
        types: &[("name", "VARCHAR")],
    };
    let made = statements(&target, &edits).unwrap();
    assert!(made[0].sql.contains("WHERE id = 42\n"), "{}", made[0].sql);
    assert_eq!(file.apply_edits(&made).unwrap(), Applied::Done { rows: 1 });
    // One an order points at stays.
    let applied = delete(&file, &customers, ("sales", "customers"), &key);
    assert!(
        matches!(applied, Applied::Refused(Refusal::Server { .. })),
        "{applied:?}"
    );
    // A column called rowid hides the row's own.
    file.run("CREATE TABLE odd (rowid INTEGER, x INTEGER)")
        .unwrap();
    assert_eq!(whole(&file, "main", "odd").key, None);
}

fn import(file: &Lake, plan: &Plan<'_>, rows: &[[&str; 3]]) -> sequelizer_engine::import::Report {
    let records: Vec<Record> = rows
        .iter()
        .zip(2..)
        .map(|(fields, line)| {
            fields
                .iter()
                .fold(Record::new(line), |record, field| record.with(field))
        })
        .collect();
    let mut batches = vec![Ok(records)].into_iter();
    match file
        .import(plan, &mut || batches.next(), &mut |_| true, true)
        .unwrap()
    {
        Imported::Done(report) => report,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_import_keeps_to_the_keys_there_are() {
    let (_folder, file) = made();
    let column = |file, name, type_name| Column {
        file,
        name,
        type_name,
    };
    let columns = [
        column(0, "id", "INTEGER"),
        column(1, "name", "VARCHAR"),
        column(2, "email", "VARCHAR"),
    ];
    // DuckDB won't change a column others are kept unique by in a row that
    // is pointed at, so only the name is.
    let named = [column(0, "id", "INTEGER"), column(1, "name", "VARCHAR")];
    let plan = Plan {
        schema: "sales",
        table: "customers",
        columns: &columns,
        create: false,
        key: &[],
    };
    let rows = [
        ["500", "New", "new@example.com"],
        ["500", "Twice", "twice@example.com"],
        ["7", "There already", "seven@example.com"],
        ["501", "Same address", "c8@example.com"],
        ["502", "Another", "other@example.com"],
    ];
    let report = import(&file, &plan, &rows);
    assert_eq!(
        (report.inserted, report.updated, report.failed),
        (2, 0, 3),
        "{report:?}"
    );
    let keyed = Plan {
        key: &["id"],
        columns: &named,
        ..plan
    };
    let report = import(
        &file,
        &keyed,
        &[
            ["7", "Seven", "seven@example.com"],
            ["503", "X", "x@example.com"],
        ],
    );
    assert_eq!(
        (report.inserted, report.updated, report.failed),
        (1, 1, 0),
        "{report:?}"
    );
    let seven = "SELECT name FROM sales.customers WHERE id = 7";
    assert_eq!(one(&file, seven).as_deref(), Some("Seven"));
    let orders = [
        column(0, "id", "BIGINT"),
        column(1, "customer_id", "INTEGER"),
    ];
    let orders = Plan {
        table: "orders",
        columns: &orders,
        ..plan
    };
    let report = import(&file, &orders, &[["20000", "9999", ""], ["20001", "1", ""]]);
    assert_eq!((report.inserted, report.failed), (1, 1), "{report:?}");
    assert_eq!(&*report.rejected[0].code, "23503");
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
fn the_ai_only_reads_the_files_own_tables() {
    let (folder, file) = made();
    let ai = AiLake::open_file(&path(&folder), Storage::Plain).unwrap();
    let csv = folder.path().join("people.csv");
    std::fs::write(&csv, "a,b\n1,2\n").unwrap();
    file.run(&format!(
        "ATTACH '{}' AS other",
        folder.path().join("other.duckdb").display()
    ))
    .unwrap();
    file.run("CREATE TABLE other.main.secret AS SELECT 1 AS x")
        .unwrap();
    file.run(&format!(
        "CREATE VIEW peek AS SELECT * FROM read_csv('{}')",
        csv.display()
    ))
    .unwrap();
    for sql in [
        "DELETE FROM sales.orders",
        "WITH x AS (DELETE FROM sales.orders RETURNING *) SELECT * FROM x",
        "SELECT 1; SELECT 2",
        "SELECT 1); DROP TABLE sales.orders; SELECT * FROM (SELECT 1",
        "CREATE TEMP TABLE t (a INT)",
        "COPY sales.orders TO 'out.parquet'",
        "ATTACH 'x.db'",
        "SET threads = 1",
        "SUMMARIZE sales.orders",
        "SELECT nextval('sales.order_ids')",
        "SELECT * FROM duckdb_secrets()",
        "SELECT * FROM duckdb_tables()",
        "SELECT * FROM information_schema.tables",
        "SELECT * FROM query('SELECT 1')",
        "SELECT * FROM read_text('/etc/hosts')",
        "SELECT * FROM '/etc/hosts'",
        &format!("SELECT * FROM '{}'", csv.display()),
        &format!(
            "SELECT 1 WHERE EXISTS (SELECT * FROM \"{}\")",
            csv.display()
        ),
        "SELECT * FROM glob('/*')",
        "SELECT getenv('HOME')",
        "SELECT current_setting('temp_directory')",
        "SELECT * FROM peek",
        "SELECT * FROM other.main.secret",
    ] {
        let error = ai.read(sql, &reading()).expect_err(sql);
        assert!(!error.to_string().is_empty(), "{sql}");
        ai.plan(sql, &reading(), true).expect_err(sql);
    }
    let rows = ai
        .read(
            "SELECT status, count(*) FROM sales.paid JOIN notes ON n = id GROUP BY 1",
            &reading(),
        )
        .unwrap();
    assert_eq!(rows.rows.len(), 1);
    // It sees what a window changes, at once.
    file.run("DELETE FROM sales.orders WHERE id < 5000")
        .unwrap();
    let left = ai
        .read("SELECT count(*) FROM sales.orders", &reading())
        .unwrap();
    assert_eq!(left.rows[0][0].as_deref(), Some("5000"));
    assert!(!ai.is_old().unwrap());
}

#[test]
fn the_ai_keeps_to_its_scope_and_off_personal_columns() {
    let (folder, file) = made();
    file.run("COMMENT ON COLUMN sales.customers.name IS 'Who [pii]'")
        .unwrap();
    let ai = AiLake::open_file(&path(&folder), Storage::Plain).unwrap();
    let scoped = Reading {
        scope: AiScope::parse("sales.customers").unwrap(),
        ..reading()
    };
    ai.read("SELECT id FROM sales.customers", &scoped).unwrap();
    for sql in [
        "SELECT id FROM sales.orders",
        "SELECT id FROM sales.paid",
        "SELECT id FROM sales.customers WHERE id IN (SELECT customer_id FROM sales.orders)",
        "SELECT count(*) FROM sales.orders",
        "SELECT max(id) FROM sales.orders",
        "SELECT id FROM sales.orders WHERE id = 5",
    ] {
        let error = ai.read(sql, &scoped).expect_err(sql);
        assert!(error.to_string().contains("sales.orders"), "{sql}: {error}");
    }
    let marked: Marked = [MarkedColumn {
        schema: "sales".into(),
        table: "customers".into(),
        column: "email".into(),
    }]
    .into_iter()
    .collect();
    let strict = Reading {
        personal: (Personal::Never, marked),
        ..reading()
    };
    ai.read("SELECT id FROM (SELECT * FROM sales.customers)", &strict)
        .unwrap();
    let personal = [
        "SELECT * FROM sales.customers",
        "SELECT c FROM sales.customers c",
        "SELECT hash(c) FROM sales.customers c",
        "SELECT max(email) FROM sales.customers",
        "SELECT min(name) FROM sales.customers",
        "SELECT id FROM sales.customers WHERE email = 'c1@example.com'",
        "SELECT id FROM sales.customers WHERE email > 'zzzz'",
        "SELECT count(*) FROM sales.customers WHERE email = 'nobody'",
        "SELECT id FROM sales.customers ORDER BY email LIMIT 1",
        "SELECT o.id FROM sales.orders o JOIN sales.customers c ON c.email = o.status",
        "SELECT count(DISTINCT email) FROM sales.customers",
        "SELECT 1 WHERE EXISTS (FROM sales.customers WHERE email = 'c1@example.com')",
    ];
    for sql in personal {
        let error = ai.read(sql, &strict).expect_err(sql);
        assert!(error.to_string().contains("personal"), "{sql}: {error}");
    }
    // A window that lets DuckDB answer from kept figures ends its reads.
    file.run("SET GLOBAL disabled_optimizers = ''").unwrap();
    let error = ai
        .read("SELECT id FROM sales.customers", &strict)
        .unwrap_err();
    assert!(error.to_string().contains("disabled_optimizers"), "{error}");
}

#[test]
fn a_drafted_write_says_what_it_changes_and_a_trial_changes_nothing() {
    let (_folder, file) = made();
    let run = |sql: &str, finish| {
        file.drafted_write(sql, AiAccess::DraftWrites, Limits::default(), finish)
    };
    for (sql, does, table, rows) in [
        (
            "UPDATE sales.orders SET status = 'x' WHERE id < 5",
            "Update",
            "sales.orders",
            5,
        ),
        ("DELETE FROM notes WHERE n = 1", "Delete", "notes", 1),
        (
            "INSERT INTO \"notes\" VALUES (1, 'a')",
            "Insert",
            "notes",
            1,
        ),
        (
            "INSERT INTO sales.customers VALUES (1, 'a', 'b') ON CONFLICT DO NOTHING",
            "Insert",
            "sales.customers",
            0,
        ),
    ] {
        let wrote = run(sql, Finish::Rollback).unwrap_or_else(|error| panic!("{sql}: {error}"));
        assert_eq!(
            (&*wrote.write.operation, &*wrote.write.table),
            (does, table),
            "{sql}"
        );
        assert_eq!(wrote.rows, rows, "{sql}");
    }
    assert_eq!(
        one(&file, "SELECT count(*) FROM notes").as_deref(),
        Some("300000")
    );
    for sql in [
        "DROP TABLE notes",
        "INSERT INTO notes SELECT 1, content FROM read_text('/etc/hosts')",
        "SELECT 1",
    ] {
        run(sql, Finish::PlanOnly).expect_err(sql);
    }
    assert!(matches!(file.run("FROM notes").unwrap(), Ran::Rows(_)));
}

/// Nothing is reached: only whether `DuckDB` knows every word it is told.
#[test]
fn every_way_in_to_every_store_is_one_duckdb_takes() {
    use sequelizer_engine::storage::{ObjectStore, StoreKeys, StoreOptions};

    let folder = Folder::new();
    let file = Lake::open_file(&path(&folder), true).unwrap();
    let said = || Some(Box::from("https://said.example.com"));
    for store in ObjectStore::ALL {
        for way in store.ways() {
            let to = StoreKeys {
                store,
                way: *way,
                id: "id".into(),
                region: said(),
                endpoint: said(),
                more: StoreOptions {
                    role: None,
                    external_id: None,
                    tenant: said(),
                    kms_key: (store == ObjectStore::S3).then(|| "k".into()),
                    project: (store == ObjectStore::Gcs).then(|| "p".into()),
                    bucket_in_host: true,
                    requester_pays: store == ObjectStore::S3,
                    unchecked: true,
                },
            };
            let keys = sequelizer_lake::Keys {
                to: &to,
                id: &to.id,
                secret: "it's",
                session: Some("session"),
                region: Some("eu-west-1"),
            };
            file.renew(&keys)
                .unwrap_or_else(|error| panic!("{store:?} {way:?}: {error}"));
        }
    }
}

/// A value inside a JSON column is read as a column of its own, after the
/// table's: cut as they are, and read whole by the row's key.
#[test]
fn a_json_member_is_read_as_a_column() {
    use sequelizer_engine::json::Step;
    use sequelizer_engine::rows::{Member, RowValue};

    let (_folder, file) = made();
    for sql in [
        "CREATE TABLE events (id INTEGER PRIMARY KEY, doc JSON)",
        r#"INSERT INTO events VALUES (1, '{"it''s": {"city": "Lisbon"}, "tags": ["a", "b"]}'),
           (2, json_object('it''s', json_object('city', repeat('x', 9000)))), (3, NULL)"#,
    ] {
        file.run(sql).unwrap();
    }
    let table = whole(&file, "main", "events");
    let members = [
        Member::of("doc", &[Step::Key("it's".into()), Step::Key("city".into())]),
        Member::of("doc", &[Step::Key("tags".into()), Step::Index(1)]),
    ];
    let own = [Box::from("id"), Box::from("doc")];
    let query = TableQuery {
        schema: "main",
        table: "events",
        key: table.key.as_ref().unwrap(),
        filters: &[],
        columns: Some(&own),
        members: &members,
        order: None,
    };
    let first = file.table_rows(&query, 2, false).unwrap();
    let names: Vec<&str> = first.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["id", "doc", "doc.it's.city", "doc.tags.1"]);
    let said = |at| match first.first.cell(0, at) {
        Some(Cell::Text { text, .. }) => text.to_owned(),
        _ => panic!("a text"),
    };
    assert_eq!((said(2), said(3)), ("Lisbon".into(), "b".into()));
    assert!(matches!(
        first.first.cell(1, 2),
        Some(Cell::Text { cut: true, .. })
    ));
    let key = key_of(&first.first, 1, &first.key_at).unwrap();
    assert_eq!(
        file.row_value(&query, &key, "doc.it's.city").unwrap(),
        RowValue::Text("x".repeat(9000))
    );
    let rest = file.table_page(&query, Some(&key), 0, 2, 2).unwrap();
    assert_eq!((rest.rows(), rest.cell(0, 2)), (1, Some(Cell::Null)));
}

/// 80 MB returned by a statement that can't run again: it finishes, its
/// rows are counted, and only so many are kept.
#[test]
fn what_a_statement_returns_is_kept_up_to_a_limit() {
    let (_folder, file) = made();
    file.run("CREATE TABLE wide (a VARCHAR)").unwrap();
    let sql = "INSERT INTO wide SELECT repeat('x', 4000) FROM range(20000) RETURNING a";
    let Ran::Rows(mut rows) = file.run(sql).unwrap() else {
        panic!("rows");
    };
    assert_eq!(rows.count().unwrap(), 20_000);
    assert_eq!(rows.known_len(), Some(20_000));
    let first = rows.fetch(0, 200).unwrap();
    assert_eq!(first.rows(), 200);
    let error = rows.fetch(19_000, 200).unwrap_err();
    assert!(error.to_string().contains("ran once"), "{error}");
    // What was kept is still here.
    assert_eq!(rows.fetch(0, 200).unwrap().rows(), 200);
    drop(rows);
    let Ran::Rows(mut counted) = file.run("SELECT count(*) FROM wide").unwrap() else {
        panic!("rows");
    };
    let page = counted.fetch(0, 1).unwrap();
    let Some(Cell::Text { text, .. }) = page.cell(0, 0) else {
        panic!("a count");
    };
    assert_eq!(text, "20000");
}
