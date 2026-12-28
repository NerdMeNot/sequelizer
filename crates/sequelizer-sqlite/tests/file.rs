//! A file read, changed and looked into as the app does it.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a test helper that fails is a failed test"
)]

use sequelizer_engine::edit::{Applied, Edits, Refusal};
use sequelizer_engine::export::{Format, Kind};
use sequelizer_engine::filter::{Filter, Test, Unit};
use sequelizer_engine::import::{self, Imported, Record};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::{Cell, Page};
use sequelizer_engine::rows::{Export, Order, RowKey, RowValue, TableQuery};
use sequelizer_engine::{
    ColumnDefault, ConnectProblem, ConstraintKind, DdlOptions, IndexKind, ObjectDetails,
    ObjectKind, Transaction,
};
use sequelizer_sqlite::table::{Target, statements, table_ddl};
use sequelizer_sqlite::{Error, Ran, Sqlite};

/// A file in a new folder, removed after.
struct Made {
    folder: std::path::PathBuf,
    file: Sqlite,
}

impl Drop for Made {
    fn drop(&mut self) {
        // Left behind, it is in the temporary folder.
        std::fs::remove_dir_all(&self.folder).ok();
    }
}

impl Made {
    fn path(&self) -> String {
        self.folder.join("shop.db").to_string_lossy().into_owned()
    }
}

const SHOP: &str = "
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);
CREATE TABLE orders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  customer_id INT NOT NULL REFERENCES customers ON DELETE CASCADE,
  total DECIMAL(10,2) CONSTRAINT not_less CHECK (total >= 0),
  paid BOOLEAN DEFAULT 0,
  placed_at DATETIME,
  tax REAL AS (total * 0.2) STORED,
  code TEXT UNIQUE
);
CREATE INDEX orders_by_customer ON orders (customer_id, placed_at DESC);
CREATE TABLE notes (body, more ANY);
CREATE TABLE tags (tag TEXT, order_id INT, PRIMARY KEY (tag, order_id)) WITHOUT ROWID;
CREATE VIEW paid_orders AS SELECT id, total FROM orders WHERE paid;
CREATE VIEW broken AS SELECT * FROM gone;
CREATE TRIGGER touched AFTER UPDATE OF total ON orders BEGIN SELECT 1; END;
INSERT INTO customers VALUES (1, 'Ada', 'London'), (2, 'Bo', NULL), (3, 'Cy', 'Oslo');
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
  INSERT INTO orders (customer_id, total, paid, placed_at, code)
  SELECT 1 + i % 3, i * 1.5, i % 2, datetime('2026-01-01', '+' || i || ' hours'), 'c' || i FROM n;
INSERT INTO notes VALUES (5, 'a'), ('5', 1.5), (x'00ff', NULL);
INSERT INTO tags VALUES ('b', 1), ('a', 2);
";

fn shop(name: &str) -> Made {
    let folder = std::env::temp_dir().join(format!("sqz-sqlite-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = Sqlite::open(&folder.join("shop.db").to_string_lossy(), true).unwrap();
    for range in sequelizer_sql::statements(sequelizer_engine::Dialect::Sqlite, SHOP) {
        file.run(&SHOP[range]).unwrap();
    }
    Made { folder, file }
}

fn cells(page: &Page, columns: usize) -> Vec<Vec<Option<String>>> {
    (0..page.rows())
        .map(|row| {
            (0..columns)
                .map(|column| match page.cell(row, column).unwrap() {
                    Cell::Null => None,
                    Cell::Text { text, .. } => Some(text.to_owned()),
                })
                .collect()
        })
        .collect()
}

fn read(file: &Sqlite, sql: &str) -> Vec<Vec<Option<String>>> {
    let (columns, page) = file.read_only_rows(sql, 100).unwrap();
    cells(&page, columns.len())
}

fn one(file: &Sqlite, sql: &str) -> String {
    read(file, sql)[0][0].clone().unwrap()
}

#[test]
fn only_a_file_that_is_one_opens() {
    let made = shop("opens");
    let nowhere = made.folder.join("nowhere.db");
    let problem = |path: &std::path::Path| {
        Sqlite::open(&path.to_string_lossy(), false)
            .unwrap_err()
            .connect_problem()
    };
    assert_eq!(problem(&nowhere), ConnectProblem::NoFile);
    assert!(!nowhere.exists());
    let other = made.folder.join("other.db");
    std::fs::write(
        &other,
        "not a database, whatever its name says. ".repeat(40),
    )
    .unwrap();
    assert_eq!(problem(&other), ConnectProblem::NotThatFile);
    assert_eq!(made.file.name(), "shop");
}

#[test]
fn a_file_that_may_not_be_written_is_read() {
    let made = shop("kept");
    let mut allowed = std::fs::metadata(made.path()).unwrap().permissions();
    allowed.set_readonly(true);
    std::fs::set_permissions(made.path(), allowed).unwrap();
    let file = Sqlite::open(&made.path(), false).unwrap();
    assert_eq!(one(&file, "SELECT count(*) FROM orders"), "1000");
    let error = file.run("DELETE FROM orders").unwrap_err().to_string();
    assert!(error.contains("only be read"), "{error}");
    let table = file.whole_table("main", "orders").unwrap().unwrap();
    assert!(!table.details.writes.insert && !table.details.columns[1].updatable);
}

#[test]
fn rows_are_read_a_page_at_a_time_and_the_file_let_go() {
    let made = shop("pages");
    let sql = "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 3000000) \
               SELECT i, 'row ' || i AS words, i / 2.0 AS half, date('2026-01-01') AS day FROM n;";
    let Ran::Rows(mut rows) = made.file.run(sql).unwrap() else {
        panic!("rows");
    };
    let types: Vec<&str> = rows.columns().iter().map(|c| &*c.type_name).collect();
    assert_eq!(types, ["INTEGER", "TEXT", "REAL", "DATE"]);
    assert!(rows.columns()[0].numeric && !rows.columns()[1].numeric);
    assert_eq!(rows.known_len(), None);
    // Nothing is held: another program writes meanwhile.
    let other = Sqlite::open(&made.path(), false).unwrap();
    other.run("DELETE FROM tags").unwrap();
    let page = rows.fetch(2_500_000, 2).unwrap();
    assert_eq!(
        cells(&page, 3)[1],
        [
            Some("2500001".into()),
            Some("row 2500001".into()),
            Some("1250000.5".into())
        ]
    );
    assert_eq!(
        cells(&rows.fetch(10, 1).unwrap(), 1)[0][0].as_deref(),
        Some("10")
    );
    assert_eq!(rows.count().unwrap(), 3_000_001);
    let last = rows.fetch(3_000_000, 256).unwrap();
    assert_eq!((last.rows(), last.start), (1, 3_000_000));
}

/// 80 MB returned by a statement that can't run again: it finishes, its
/// rows are counted, and only so many are kept.
#[test]
fn what_a_statement_returns_is_kept_up_to_a_limit() {
    let made = shop("returned");
    let file = &made.file;
    file.run("CREATE TABLE t (a)").unwrap();
    let sql = "INSERT INTO t WITH RECURSIVE n(i) AS \
               (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) \
               SELECT printf('%4000d', i) FROM n RETURNING a";
    let Ran::Rows(mut rows) = file.run(sql).unwrap() else {
        panic!("rows");
    };
    assert_eq!(rows.known_len(), Some(20_000));
    let first = rows.fetch(0, 200).unwrap();
    assert_eq!(first.rows(), 200);
    let error = rows.fetch(19_000, 200).unwrap_err();
    assert!(error.to_string().contains("ran once"), "{error}");
    // What was kept is still here.
    assert_eq!(rows.fetch(0, 200).unwrap().rows(), 200);
    drop(rows);
    assert_eq!(one(file, "SELECT count(*) FROM t"), "20000");
}

#[test]
fn what_a_statement_did_is_told() {
    let made = shop("told");
    let file = &made.file;
    let done = |sql: &str| match file.run(sql).unwrap() {
        Ran::Done { rows } => rows,
        Ran::Rows(_) => panic!("{sql} gave rows"),
    };
    assert_eq!(
        done("UPDATE customers SET city = 'Rome' WHERE id > 1"),
        Some(2)
    );
    assert_eq!(done("CREATE TABLE t (a)"), None);
    assert_eq!(done("BEGIN"), None);
    assert_eq!(file.transaction(), Transaction::Open);
    // It ran once: its rows are here, and it isn't run again for a page.
    let Ran::Rows(mut rows) = file
        .run("INSERT INTO t VALUES (1), (2) RETURNING a")
        .unwrap()
    else {
        panic!("rows");
    };
    assert_eq!(rows.known_len(), Some(2));
    assert_eq!(rows.fetch(0, 10).unwrap().rows(), 2);
    drop(rows);
    done("ROLLBACK");
    assert_eq!(one(file, "SELECT count(*) FROM t"), "0");
    assert!(matches!(
        file.run("PRAGMA table_info(orders)").unwrap(),
        Ran::Rows(_)
    ));
    let error = file.run("SELECT 1 FROM orders WHERE idd = 2").unwrap_err();
    assert_eq!(error.at(), Some(27), "{error}");
    let error = file.run("SELECT * FROM orders WHERE id = :id").unwrap_err();
    assert!(error.to_string().contains("parameters"));
}

#[test]
fn only_reads_are_read_apart() {
    let made = shop("apart");
    for sql in [
        "DELETE FROM orders",
        "PRAGMA query_only = 0",
        "ATTACH 'x.db' AS x",
        "SELECT 1; DELETE FROM orders",
        "INSERT INTO tags VALUES ('z', 9) RETURNING tag",
        "WITH a AS (SELECT 1) DELETE FROM orders",
    ] {
        assert!(made.file.read_only_rows(sql, 5).is_err(), "{sql}");
    }
    assert_eq!(one(&made.file, "SELECT count(*) FROM orders"), "1000");
}

#[test]
fn a_results_columns_are_known_by_their_tables() {
    let made = shop("origins");
    let (columns, _) = made
        .file
        .read_only_rows(
            "SELECT total AS t, total + 1, name FROM orders JOIN customers c ON 1",
            1,
        )
        .unwrap();
    assert_eq!(
        (&*columns[0].type_name, &*columns[1].type_name),
        ("DECIMAL(10,2)", "REAL")
    );
    assert!(columns[1].from.is_none());
    let asked: Vec<_> = columns.iter().filter_map(|column| column.from).collect();
    let named: Vec<String> = made
        .file
        .origins(&asked)
        .unwrap()
        .into_iter()
        .map(|(_, table, column)| format!("{}.{column}", table.table))
        .collect();
    assert_eq!(named, ["orders.total", "customers.name"]);
}

#[test]
fn what_is_in_the_file_is_listed() {
    let made = shop("listed");
    let listing = made.file.objects().unwrap();
    let names: Vec<_> = listing
        .objects()
        .iter()
        .map(|object| (&*object.name, object.kind, object.rows))
        .collect();
    assert!(
        names.contains(&("orders", ObjectKind::Table, Some(1000))),
        "{names:?}"
    );
    assert!(names.contains(&("broken", ObjectKind::View, None)));
    assert!(!names.iter().any(|(name, ..)| name.starts_with("sqlite_")));
    let touched = listing
        .objects()
        .iter()
        .find(|object| object.kind == ObjectKind::Trigger)
        .unwrap();
    assert_eq!(
        (&*touched.name, touched.detail.as_deref()),
        ("touched on orders", Some("update"))
    );
    let by_customer = listing
        .objects()
        .iter()
        .find(|object| object.kind == ObjectKind::Index)
        .unwrap();
    assert_eq!(
        (&*by_customer.name, by_customer.detail.as_deref()),
        ("orders_by_customer", Some("orders"))
    );
    let Some(ObjectDetails::Index(found)) = made
        .file
        .object("main", "orders_by_customer", ObjectKind::Index)
        .unwrap()
    else {
        panic!("an index has a page");
    };
    assert_eq!(
        (&*found.on, &*found.index.definition),
        ("orders", "(customer_id, placed_at)")
    );
    assert!(found.index.statement.starts_with("CREATE INDEX"));
    assert!(found.index.bytes >= 4096);
    let Some(ObjectDetails::Trigger(found)) = made
        .file
        .object("main", "touched on orders", ObjectKind::Trigger)
        .unwrap()
    else {
        panic!("a trigger has a page");
    };
    assert_eq!(
        (&*found.on, found.on_kind, &*found.trigger.when),
        (
            "orders",
            ObjectKind::Table,
            "AFTER UPDATE OF total, each row"
        )
    );
    // Put back as it was, in place of the one there is.
    let sql = sequelizer_sqlite::table::replace_trigger(
        "main",
        &found.trigger.name,
        &found.trigger.statement,
    );
    // As Query runs it: a statement at a time, the trigger's own whole.
    let statements = sequelizer_sql::statements(sequelizer_engine::Dialect::Sqlite, &sql);
    assert_eq!(statements.len(), 2, "{sql}");
    for statement in statements {
        made.file.run(&sql[statement]).unwrap();
    }
    let catalog = made.file.catalog().unwrap();
    let orders = catalog
        .tables()
        .iter()
        .find(|table| *table.name.table == *"orders")
        .unwrap();
    assert_eq!(orders.references[0].target.table, "customers".into());
    // Its key, though the statement leaves it out.
    assert_eq!(&*orders.references[0].target_columns[0], "id");
    let arrival = made.file.arrival().unwrap();
    assert_eq!((&*arrival.listed[0].name, arrival.tables), ("orders", 4));
    assert!(arrival.bytes > 0 && !arrival.is_sized());
    let before = made.file.fingerprint().unwrap();
    made.file.run("ALTER TABLE tags ADD COLUMN colour").unwrap();
    assert_ne!(made.file.fingerprint().unwrap(), before);
    assert_eq!(made.file.views_mentioning("ORDERS").unwrap().len(), 1);
    let Some(ObjectDetails::View(view)) = made
        .file
        .object("main", "paid_orders", ObjectKind::View)
        .unwrap()
    else {
        panic!("a view");
    };
    assert_eq!(&*view.definition, "SELECT id, total FROM orders WHERE paid");
    assert_eq!(view.columns.len(), 2);
}

#[test]
fn a_tables_structure_says_its_keys_and_rules() {
    let made = shop("structure");
    let table = made.file.whole_table("main", "orders").unwrap().unwrap();
    let details = &table.details;
    let column = |name: &str| details.columns.iter().find(|c| *c.name == *name).unwrap();
    assert_eq!(
        column("id").default,
        Some(ColumnDefault::Identity { always: false })
    );
    assert!(!column("id").nullable && column("total").nullable);
    assert!(matches!(
        &column("tax").default,
        Some(ColumnDefault::Generated { expression, stored: true }) if &**expression == "total * 0.2"
    ));
    let rules: Vec<_> = details
        .constraints
        .iter()
        .map(|c| (&*c.name, c.kind, &*c.definition))
        .collect();
    assert_eq!(
        rules,
        [
            ("", ConstraintKind::PrimaryKey, "PRIMARY KEY (id)"),
            ("", ConstraintKind::Unique, "UNIQUE (code)"),
            (
                "",
                ConstraintKind::ForeignKey,
                "FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE"
            ),
            ("not_less", ConstraintKind::Check, "CHECK (total >= 0)"),
        ]
    );
    let kinds: Vec<_> = details.indexes.iter().map(|i| (&*i.name, i.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("rowid", IndexKind::Primary),
            ("sqlite_autoindex_orders_1", IndexKind::Unique),
            ("orders_by_customer", IndexKind::Plain)
        ]
    );
    assert!(details.points_to[0].indexed);
    assert!(details.about.heap_bytes >= 4096 && details.indexes[2].bytes >= 4096);
    assert_eq!(
        &*details.triggers[0].when,
        "AFTER UPDATE OF total, each row"
    );
    assert!(details.triggers[0].fires_on_update(&["total"]));
    let customers = made.file.whole_table("main", "customers").unwrap().unwrap();
    assert_eq!(&*customers.details.pointed_from[0].other_name, "orders");
    let ddl = table_ddl(&table, DdlOptions::default());
    for part in [
        "CREATE TABLE orders (",
        "CREATE INDEX orders_by_customer",
        "CREATE TRIGGER",
    ] {
        assert!(ddl.text.contains(part), "{}", ddl.text);
    }
    assert_eq!(
        made.file.whole_table("main", "gone").unwrap().map(|_| ()),
        None
    );
}

fn query<'a>(table: &'a str, key: &'a RowKey, filters: &'a [Filter]) -> TableQuery<'a> {
    TableQuery {
        schema: "main",
        table,
        key,
        filters,
        columns: None,
        members: &[],
        order: None,
    }
}

fn key_of(file: &Sqlite, table: &str) -> RowKey {
    file.whole_table("main", table)
        .unwrap()
        .unwrap()
        .key
        .unwrap()
}

/// Rows in a column's order: by its values, not by the text a page shows,
/// and by their key where it is the same, so no row is on two pages.
#[test]
fn rows_come_in_a_columns_order() {
    let made = shop("ordered");
    let file = &made.file;
    file.run("CREATE TABLE sales (id INTEGER PRIMARY KEY, amount INTEGER)")
        .unwrap();
    file.run("INSERT INTO sales VALUES (1, 9), (2, 100), (3, 10), (4, 9)")
        .unwrap();
    let key = key_of(file, "sales");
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
            order: Some(&order),
            ..query("sales", &key, &[])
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

#[test]
fn a_tables_rows_are_paged_by_their_key() {
    let made = shop("paged");
    let file = &made.file;
    for (table, columns, rows) in [("orders", 7, 1000), ("tags", 2, 2), ("notes", 2, 3)] {
        let key = key_of(file, table);
        let query = query(table, &key, &[]);
        let first = file.table_rows(&query, 1, false).unwrap();
        let width = first.columns.len() + key.columns.len();
        assert_eq!(first.columns.len(), columns);
        let after: Vec<Box<str>> = first
            .key_at
            .iter()
            .map(|at| cells(&first.first, width)[0][*at].clone().unwrap().into())
            .collect();
        let next = file.table_page(&query, Some(&after), 0, 1, 1).unwrap();
        assert_ne!(
            cells(&next, width)[0],
            cells(&first.first, width)[0],
            "{table}"
        );
        assert_eq!(file.count_table(&query).unwrap(), rows);
        assert!(matches!(
            file.row_value(&query, &after, &first.columns[0].name)
                .unwrap(),
            RowValue::Text(_)
        ));
    }
    let key = key_of(file, "orders");
    let newest = file
        .table_rows(&query("orders", &key, &[]), 2, true)
        .unwrap();
    assert_eq!(cells(&newest.first, 1)[0][0].as_deref(), Some("1000"));
}

/// 5 and '5' are two keys there, and look alike: a change to one could be
/// made to the other.
#[test]
fn a_key_without_a_type_never_tells_rows_apart() {
    let made = shop("untyped");
    let file = &made.file;
    for sql in [
        "CREATE TABLE loose (k PRIMARY KEY, v TEXT) WITHOUT ROWID",
        "INSERT INTO loose VALUES (5, 'number'), ('5', 'text')",
        "CREATE TABLE typed (k TEXT PRIMARY KEY, v TEXT) WITHOUT ROWID",
        "CREATE TABLE numbered (k PRIMARY KEY, v TEXT)",
    ] {
        file.run(sql).unwrap();
    }
    let key = |table| file.whole_table("main", table).unwrap().unwrap().key;
    assert!(key("loose").is_none());
    assert_eq!(&*key("typed").unwrap().columns[0].name, "k");
    // Told apart by the rows' own numbers.
    assert_eq!(&*key("numbered").unwrap().columns[0].name, "rowid");
}

#[test]
fn filters_find_what_they_say() {
    let made = shop("filters");
    let file = &made.file;
    file.run("INSERT INTO orders (customer_id, placed_at, code) VALUES (1, datetime('now', '-3 days'), '{\"a\": [7]}')")
        .unwrap();
    file.run("INSERT INTO orders (customer_id, placed_at) VALUES (1, unixepoch('now', '-1 days'))")
        .unwrap();
    let count = |table: &str, column: &str, type_name: &str, test: Test| {
        let filters = [Filter {
            column: column.into(),
            type_name: type_name.into(),
            test,
        }];
        let key = key_of(file, table);
        file.count_table(&query(table, &key, &filters)).unwrap()
    };
    assert_eq!(
        count(
            "orders",
            "total",
            "DECIMAL(10,2)",
            Test::Above("1498".into())
        ),
        2
    );
    assert_eq!(
        count("orders", "code", "TEXT", Test::Equals("c7".into())),
        1
    );
    assert_eq!(
        count("orders", "code", "TEXT", Test::Contains("C99".into())),
        11
    );
    assert_eq!(
        count("orders", "paid", "BOOLEAN", Test::Equals("true".into())),
        500
    );
    // Kept as text and as seconds, both are times.
    let week = |unit, amount| Test::InLast { amount, unit };
    assert_eq!(
        count("orders", "placed_at", "DATETIME", week(Unit::Week, 1)),
        2
    );
    assert_eq!(
        count("orders", "placed_at", "DATETIME", week(Unit::Day, 2)),
        1
    );
    let path = Test::PathEquals {
        path: ["a".into(), "0".into()].into(),
        value: "7".into(),
    };
    assert_eq!(count("orders", "code", "TEXT", path), 1);
    // Either 5 is meant where the column doesn't say.
    assert_eq!(count("notes", "body", "ANY", Test::Equals("5".into())), 2);
    let filters = [Filter {
        column: "customer_id".into(),
        type_name: "INT".into(),
        test: Test::Equals("2".into()),
    }];
    let key = key_of(file, "orders");
    let plan = file.plan_rows(&query("orders", &key, &filters)).unwrap();
    assert_eq!(plan.rows, 334);
    assert_eq!(plan.index.as_deref(), Some("orders_by_customer"));
}

fn edit(
    file: &Sqlite,
    table: &str,
    key: &[&str],
    column: &str,
    was: Option<&str>,
    to: &str,
) -> Applied {
    let row_key = key_of(file, table);
    let mut edits = Edits::default();
    edits.set(key, column, was, Some(to));
    let types = file.columns("main", table).unwrap();
    let types: Vec<(&str, &str)> = types.iter().map(|c| (&*c.name, &*c.type_name)).collect();
    let target = Target {
        schema: "main",
        table,
        key: &row_key,
        types: &types,
    };
    file.apply_edits(&statements(&target, &edits).unwrap())
        .unwrap()
}

#[test]
fn edits_change_one_row_or_nothing() {
    let made = shop("edits");
    let file = &made.file;
    let done = Applied::Done { rows: 1 };
    assert_eq!(
        edit(file, "orders", &["7"], "total", Some("10.5"), "11.25"),
        done
    );
    assert_eq!(one(file, "SELECT total FROM orders WHERE id = 7"), "11.25");
    assert!(matches!(
        edit(file, "orders", &["7"], "total", Some("10.5"), "12"),
        Applied::Refused(Refusal::Stale { statement: 0 })
    ));
    let Applied::Refused(Refusal::Server { message, .. }) =
        edit(file, "orders", &["7"], "total", Some("11.25"), "-1")
    else {
        panic!("a check");
    };
    assert!(message.contains("not_less"), "{message}");
    assert_eq!(file.transaction(), Transaction::Idle);
    assert_eq!(edit(file, "tags", &["a", "2"], "tag", Some("a"), "c"), done);
    // A row with no key, by its number: not once the file was tidied.
    let version = file.fingerprint().unwrap();
    assert_eq!(
        edit(file, "notes", &["2", &version], "body", Some("5"), "six"),
        done
    );
    assert_eq!(
        one(file, "SELECT group_concat(typeof(body)) FROM notes"),
        "integer,text,blob"
    );
    file.run("VACUUM").unwrap();
    assert!(matches!(
        edit(file, "notes", &["2", &version], "body", Some("six"), "5"),
        Applied::Refused(Refusal::Stale { .. })
    ));
}

#[test]
fn an_import_sets_aside_what_does_not_fit() {
    let made = shop("import");
    let file = &made.file;
    let columns = [
        (0, "id", "INTEGER"),
        (1, "customer_id", "INT"),
        (2, "total", "DECIMAL(10,2)"),
        (3, "placed_at", "DATETIME"),
        (4, "code", "TEXT"),
    ]
    .map(|(file, name, type_name)| import::Column {
        file,
        name,
        type_name,
    });
    let lines = [
        ["1", "2", "9.5", "2026-05-01", "x1"],
        ["2001", "1", "ten", "2026-05-01", "x2"],
        ["2002", "9", "1", "2026-05-01", "x3"],
        ["2003", "1", "-1", "2026-05-01", "x4"],
        ["2004", "", "1", "2026-05-01", "x5"],
        ["2005", "1", "1", "01/05/2026", "x6"],
        ["2006", "1", "1", "2026-05-01T10:00:00Z", "x7"],
        ["2006", "1", "1", "2026-05-01", "x8"],
        ["2007", "1", "1", "", "c2"],
    ];
    let run = |key: &[&str], commit| {
        let plan = import::Plan {
            schema: "main",
            table: "orders",
            columns: &columns,
            create: false,
            key,
        };
        let records = lines
            .iter()
            .zip(2..)
            .map(|(fields, line)| fields.iter().fold(Record::new(line), |r, f| r.with(f)))
            .collect();
        let mut batches = Some(Ok(records));
        file.import(&plan, &mut || batches.take(), &mut |_| true, commit)
            .unwrap()
    };
    let Imported::Done(report) = run(&["id"], false) else {
        panic!("a report");
    };
    assert_eq!((report.inserted, report.updated, report.failed), (1, 1, 7));
    let codes: Vec<_> = report
        .rejected
        .iter()
        .map(|r| (r.line, &*r.code, r.column))
        .collect();
    assert_eq!(
        codes,
        [
            (3, "22P02", Some(2)),
            (4, "23503", None),
            (5, "23514", None),
            (6, "23502", Some(1)),
            (7, "22007", Some(3)),
            (9, "23505", None),
            (10, "23505", Some(4))
        ]
    );
    assert_eq!(report.runs, [(3, 7), (9, 10)]);
    assert_eq!(one(file, "SELECT count(*) FROM orders"), "1000");
    let Imported::Done(report) = run(&["id"], true) else {
        panic!("a report");
    };
    assert_eq!(report.updated, 1);
    assert_eq!(one(file, "SELECT total FROM orders WHERE id = 1"), "9.5");
    assert_eq!(one(file, "SELECT count(*) FROM orders"), "1001");
    // Without its key every record is a new row.
    let Imported::Done(report) = run(&[], false) else {
        panic!("a report");
    };
    assert_eq!(report.updated, 0);
    file.run("BEGIN").unwrap();
    assert_eq!(run(&[], true), Imported::InTransaction);
}

#[test]
fn rows_are_taken_out_whole() {
    let made = shop("whole");
    let file = &made.file;
    let long = "x".repeat(20_000);
    file.run(&format!("INSERT INTO notes VALUES ('{long}', 'it''s')"))
        .unwrap();
    let mut read = Vec::new();
    let total = file
        .read_whole("SELECT * FROM notes", &mut |part| {
            read.extend(part.rows().map(|row| row[0].unwrap_or_default().len()));
            true
        })
        .unwrap();
    assert_eq!((total, read.last()), (4, Some(&20_000)));
    let key = key_of(file, "notes");
    let columns = [("body".into(), Kind::Text), ("more".into(), Kind::Text)];
    let part = file
        .export_part(
            &query("notes", &key, &[]),
            None,
            3,
            &columns,
            Export::Insert,
        )
        .unwrap();
    assert_eq!(
        part.text,
        "INSERT INTO notes (body, more) VALUES\n  (5, 'a'),\n  (5, 1.5),\n  (x'00ff', NULL);\n"
    );
    let next = file
        .export_part(
            &query("notes", &key, &[]),
            part.next.as_deref(),
            3,
            &columns,
            Export::Text(Format::Csv),
        )
        .unwrap();
    assert_eq!((next.rows, next.next), (1, None));
}

#[test]
fn figures_come_from_the_rows() {
    let made = shop("figures");
    let file = &made.file;
    let profile = file.profile("main", "orders").unwrap();
    let column = |name: &str| profile.columns.iter().find(|c| *c.name == *name).unwrap();
    assert_eq!(column("customer_id").common.len(), 3);
    assert!(matches!(
        &column("total").spread,
        sequelizer_engine::profile::Spread::Numbers(bounds)
            if bounds.len() == 21 && bounds[0] < 1.6 && bounds[20] > 1499.0
    ));
    assert!(matches!(
        &column("placed_at").spread,
        sequelizer_engine::profile::Spread::Times(bounds) if bounds.len() == 21
    ));
    let common = file.common_values("main", "customers", "city").unwrap();
    assert_eq!(common.len(), 0);
    // A table with far more numbers than rows is still read from.
    file.run("INSERT INTO orders (id, customer_id) VALUES (900000000, 1)")
        .unwrap();
    assert_eq!(file.profile("main", "orders").unwrap().columns.len(), 7);
}

#[test]
fn plans_are_told_and_a_timed_change_is_undone() {
    let made = shop("plans");
    let file = &made.file;
    let sql = "SELECT c.name, sum(total) FROM orders o JOIN customers c ON c.id = o.customer_id \
               GROUP BY 1 ORDER BY 2";
    let plan = file.explain(sql, Explain::Plan).unwrap();
    assert!(plan.steps.len() > 3 && !plan.writes);
    let timed = file.explain(sql, Explain::Run).unwrap();
    assert_eq!(timed.steps[0].actual.unwrap().rows, Some(3.0));
    let gone = file.explain("DELETE FROM orders", Explain::Run).unwrap();
    assert!(gone.writes);
    assert_eq!(one(file, "SELECT count(*) FROM orders"), "1000");
    file.run("BEGIN").unwrap();
    assert!(matches!(
        file.explain("DELETE FROM orders", Explain::Run),
        Err(Error::Refused(_))
    ));
    assert_eq!(file.transaction(), Transaction::Open);
}

#[test]
fn a_statement_is_stopped_from_another_thread() {
    let made = shop("stopped");
    let stop = made.file.canceller();
    let clock = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        stop.cancel();
    });
    let sql =
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT max(i) FROM n";
    let error = made.file.run(sql).unwrap_err();
    clock.join().unwrap();
    assert!(error.interrupted(), "{error}");
    assert_eq!(one(&made.file, "SELECT 1"), "1");
    // A question's read, beside the person's connection.
    let stop = made.file.canceller();
    let clock = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        stop.cancel();
    });
    let error = made.file.read_only_rows(sql, 10).unwrap_err();
    clock.join().unwrap();
    assert!(error.interrupted(), "{error}");
}

/// A long value of a query is found again by how it starts, text and bytes
/// alike.
#[test]
fn a_long_value_is_found_by_its_start() {
    let made = shop("long-value");
    let sql = "SELECT id, printf('%.*c', 5000, 'x') || id AS said, \
               CAST(printf('%.*c', 5000, 'y') || id AS BLOB) AS bytes \
               FROM customers ORDER BY id; ";
    let page = made.file.read_only_rows(sql, 3).unwrap().1;
    for at in [1, 2] {
        let Some(Cell::Text { text, cut: true }) = page.cell(1, at) else {
            panic!("only its start");
        };
        let again =
            sequelizer_sql::rows_starting(sequelizer_sql::Dialect::Sqlite, sql, 3, at, text);
        let mut found = Vec::new();
        made.file
            .read_whole(&again, &mut |part| {
                found.extend(part.rows().map(|row| {
                    assert!(row[at].unwrap().starts_with(text));
                    row[at].unwrap().len()
                }));
                true
            })
            .unwrap();
        let whole = if at == 1 { 5_001 } else { 5_001 * 2 + 3 };
        assert_eq!(found, [whole; 3]);
    }
}

/// A value inside a JSON column is read as a column of its own, after the
/// table's; a row that holds no JSON has none, and stops nothing.
#[test]
fn a_json_member_is_read_as_a_column() {
    use sequelizer_engine::json::Step;
    use sequelizer_engine::rows::Member;

    let made = shop("members");
    let file = &made.file;
    file.run("CREATE TABLE events (id INTEGER PRIMARY KEY, doc TEXT)")
        .unwrap();
    file.run(
        r#"INSERT INTO events VALUES (1, '{"it''s": {"city": "Lisbon"}, "tags": ["a", "b"]}'),
        (2, json_object('it''s', json_object('city', hex(zeroblob(4500))))),
        (3, 'not {json'), (4, NULL)"#,
    )
    .unwrap();
    let key = key_of(file, "events");
    let members = [
        Member::of("doc", &[Step::Key("it's".into()), Step::Key("city".into())]),
        Member::of("doc", &[Step::Key("tags".into()), Step::Index(1)]),
    ];
    let all = TableQuery {
        members: &members,
        ..query("events", &key, &[])
    };
    let first = file.table_rows(&all, 2, false).unwrap();
    let names: Vec<&str> = first.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(names, ["id", "doc", "doc.it's.city", "doc.tags.1"]);
    let rows = cells(&first.first, 4);
    assert_eq!(rows[0][2..], [Some("Lisbon".into()), Some("b".into())]);
    assert!(matches!(
        first.first.cell(1, 2),
        Some(Cell::Text { cut: true, .. })
    ));
    assert_eq!(
        file.row_value(&all, &["2".into()], "doc.it's.city")
            .unwrap(),
        RowValue::Text("0".repeat(9000))
    );
    // The pages after, whether its own columns are named or not.
    let own = [Box::from("id"), Box::from("doc")];
    for columns in [None, Some(&own[..])] {
        let next = TableQuery { columns, ..all };
        let page = file
            .table_page(&next, Some(&["2".into()]), 0, 2, 5)
            .unwrap();
        let rows = cells(&page, 4);
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0][2], &rows[1][2]), (&None, &None));
    }
    let columns = [
        ("id".into(), Kind::Number),
        ("doc.tags.1".into(), Kind::Text),
    ];
    let part = file
        .export_part(&all, None, 1, &columns, Export::Text(Format::Csv))
        .unwrap();
    assert_eq!(part.text.replace('\r', ""), "id,doc.tags.1\n1,b\n");
}
