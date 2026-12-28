//! What a database holds, a table's page, its rows and edits, on a real
//! server.

use crate::common::Shop;
use sequelizer_context::Name;
use sequelizer_engine::edit::{Applied, Edits, Refusal};
use sequelizer_engine::export::{Format, Kind};
use sequelizer_engine::filter::{Filter, Test, Unit};
use sequelizer_engine::json::Step;
use sequelizer_engine::result::{Cell, Page};
use sequelizer_engine::rows::{Export, Member, Order, RowKey, RowValue, TableQuery};
use sequelizer_engine::{ColumnDefault, DdlOptions, Engine, ObjectDetails, ObjectKind, Version};
use sequelizer_mysql::table::{
    Target, drop_index, replace_trigger, replace_view, statements, table_ddl,
};

const MADE: &str = "CREATE TABLE customers (id INT PRIMARY KEY AUTO_INCREMENT,
       email VARCHAR(100) NOT NULL UNIQUE, meta JSON, born DATE);
     CREATE TABLE orders (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
       customer_id INT NOT NULL, status ENUM('paid','open') NOT NULL DEFAULT 'open' COMMENT 'the state',
       total DECIMAL(10,2) DEFAULT 1.5, note VARCHAR(20) DEFAULT 'it''s', ratio DOUBLE,
       placed_at DATETIME(3) DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
       twice DECIMAL(11,2) GENERATED ALWAYS AS (total * 2) STORED,
       CONSTRAINT positive CHECK (total > 0),
       KEY by_customer (customer_id, placed_at DESC), KEY part (note(5)),
       CONSTRAINT to_customer FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE
     ) COMMENT = 'Every order';
     CREATE TABLE pairs (a INT, b VARCHAR(9), v TEXT, PRIMARY KEY (a, b));
     CREATE TABLE bare (n INT, w VARCHAR(9));
     CREATE VIEW paid AS SELECT o.id, c.email FROM orders o JOIN customers c ON c.id = o.customer_id
       WHERE o.status = 'paid';
     INSERT INTO customers (email, meta) VALUES ('ada@x', '{\"city\": \"Oslo\", \"tags\": [\"a\", \"b\"]}'), ('bo@x', NULL);
     INSERT INTO orders (customer_id, status, total, ratio, placed_at)
       WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 900)
       SELECT 1 + i % 2, IF(i % 3, 'open', 'paid'), i, i / 7, '2026-01-01' + INTERVAL i HOUR FROM n;
     INSERT INTO pairs VALUES (1, 'a', 'x'), (1, 'b', 'y'), (2, 'a', REPEAT('é', 9000)), (3, 'c', NULL);
     CREATE TRIGGER stamp BEFORE INSERT ON orders FOR EACH ROW SET NEW.note = 'x';
     CREATE FUNCTION plus(a INT, b VARCHAR(9)) RETURNS INT DETERMINISTIC COMMENT 'adds' RETURN a + 1;
     CREATE PROCEDURE both_ways(IN a INT, OUT b INT) BEGIN SET b = a; END;
     CREATE EVENT nightly ON SCHEDULE EVERY 1 DAY COMMENT 'tidies' DO DELETE FROM orders WHERE id < 0;
     ANALYZE TABLE orders, customers, pairs";

#[test]
fn everything_there_is_listed() {
    let shop = Shop::with(MADE);
    let listing = shop.server.objects().unwrap();
    let mut said: Vec<String> = listing
        .objects()
        .iter()
        .map(|o| {
            let detail = o.detail.as_deref().unwrap_or_default();
            format!("{:?} {} {detail}", o.kind, o.name)
                .trim()
                .to_owned()
        })
        .collect();
    said.sort();
    for want in [
        "Table orders",
        "View paid",
        "Function plus(a int, b varchar(9)) int",
        "Function both_ways(a int, OUT b int) procedure",
        "Trigger stamp on orders insert",
        "Index by_customer on orders customer_id, placed_at",
        "Event nightly every 1 day",
    ] {
        assert!(said.iter().any(|one| one == want), "{want} in {said:#?}");
    }
    assert!(listing.schemas()[0].can_create);
    let orders = listing.objects().iter().find(|o| &*o.name == "orders");
    assert!(orders.unwrap().rows.unwrap() > 400);

    let before = shop.server.fingerprint().unwrap();
    assert_eq!(before, shop.server.fingerprint().unwrap());
    shop.run("ALTER TABLE bare ADD more INT");
    assert_ne!(before, shop.server.fingerprint().unwrap());

    let catalog = shop.server.catalog().unwrap();
    let orders = catalog.get(&Name::new("main", "orders")).unwrap();
    assert_eq!(orders.comment.as_deref(), Some("Every order"));
    let types: Vec<&str> = orders.columns.iter().map(|c| &*c.type_name).collect();
    assert_eq!(
        types[..3],
        ["bigint unsigned", "int", "enum('paid','open')"]
    );
    assert_eq!(orders.columns[2].comment.as_deref(), Some("the state"));
    assert_eq!(&*orders.references[0].target.table, "customers");
    let customers = catalog.get(&Name::new("main", "customers")).unwrap();
    assert_eq!(&*customers.columns[2].type_name, "json");
    assert!(catalog.get(&Name::new("main", "paid")).is_some());

    let arrival = shop.server.arrival().unwrap();
    assert_eq!(arrival.tables, 4);
    assert_eq!(shop.server.views_mentioning("EMAIL").unwrap().len(), 1);
    let empty = Shop::with("");
    let arrival = empty.server.arrival().unwrap();
    assert!(arrival.elsewhere.iter().any(|e| *e.name == *shop.name));
}

#[test]
fn a_tables_page_says_what_it_is() {
    let shop = Shop::with(MADE);
    let table = shop.server.whole_table("main", "orders").unwrap().unwrap();
    let d = &table.details;
    assert_eq!(d.about.comment.as_deref(), Some("Every order"));
    assert!(d.about.rows.unwrap() > 400 && d.about.heap_bytes > 0);
    let column = |name: &str| d.columns.iter().find(|c| &*c.name == name).unwrap();
    assert_eq!(
        column("id").default,
        Some(ColumnDefault::Identity { always: false })
    );
    let default = |name: &str| match &column(name).default {
        Some(ColumnDefault::Expression(said)) => said.to_lowercase(),
        other => format!("{other:?}"),
    };
    assert_eq!(default("status"), "'open'");
    assert_eq!(default("total"), "1.50");
    assert_eq!(default("note"), "'it''s'");
    assert_eq!(
        default("placed_at"),
        "current_timestamp(3) on update current_timestamp(3)"
    );
    assert!(matches!(
        &column("twice").default,
        Some(ColumnDefault::Generated { stored: true, .. })
    ));
    assert!(column("id").distinct.is_some() && column("total").readable);
    let rules: Vec<String> = d
        .constraints
        .iter()
        .map(|c| format!("{} {}", c.name, c.definition))
        .collect();
    assert_eq!(rules[0], "PRIMARY PRIMARY KEY (id)");
    assert_eq!(
        rules[1],
        "to_customer FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE"
    );
    assert_eq!(rules[2], "positive CHECK (`total` > 0)");
    assert_eq!(rules.len(), 3);
    let index = d
        .indexes
        .iter()
        .find(|i| &*i.name == "by_customer")
        .unwrap();
    // MariaDB keeps no index the other way round before 10.8.
    let version = shop.server.version();
    let is_older = shop.server.engine() == Engine::MariaDb && version < Version::new(10, 8);
    let way = if is_older { "" } else { " DESC" };
    assert_eq!(
        *index.statement,
        *format!("CREATE INDEX by_customer ON orders (customer_id, placed_at{way})")
    );
    assert!(index.bytes > 0);
    let part = d.indexes.iter().find(|i| &*i.name == "part").unwrap();
    assert_eq!(&*part.statement, "CREATE INDEX part ON orders (note(5))");
    assert_eq!(d.triggers.len(), 1);
    assert_eq!(&*d.points_to[0].other_name, "customers");
    assert_eq!(&*d.used_by[0].name, "paid");
    assert!(d.writes.insert && d.writes.delete);
    assert!(d.grants.iter().any(|g| &*g.role == "root@%"));
    let customers = shop
        .server
        .whole_table("main", "customers")
        .unwrap()
        .unwrap();
    assert_eq!(&*customers.details.pointed_from[0].other_name, "orders");
    assert_eq!(&*customers.details.columns[2].type_name, "json");
    assert!(shop.server.whole_table("main", "gone").unwrap().is_none());

    // Its script makes it again.
    let script = table_ddl(&table, DdlOptions::default()).text;
    shop.run("DROP TABLE orders");
    for part in sequelizer_sql::statements(sequelizer_sql::Dialect::MySql, &script) {
        shop.run(&script[part]);
    }
    let again = shop.server.whole_table("main", "orders").unwrap().unwrap();
    assert_eq!(again.details.constraints, table.details.constraints);
    assert_eq!(again.details.triggers, table.details.triggers);
    shop.run(&drop_index("main", "orders", "part"));
}

#[test]
fn each_object_has_its_page() {
    let shop = Shop::with(MADE);
    let of = |name: &str, kind| shop.server.object("main", name, kind).unwrap();
    let Some(ObjectDetails::View(view)) = of("paid", ObjectKind::View) else {
        panic!("a view")
    };
    assert_eq!(
        view.reads.iter().map(|r| &**r).collect::<Vec<_>>(),
        ["orders", "customers"]
    );
    assert_eq!(view.columns.len(), 2);
    shop.run(&replace_view("main", "paid", &view.definition));
    let Some(ObjectDetails::Function(function)) =
        of("plus(a int, b varchar(9))", ObjectKind::Function)
    else {
        panic!("a function")
    };
    assert_eq!(function.returns.as_deref(), Some("int"));
    assert!(
        function
            .source
            .as_deref()
            .unwrap()
            .starts_with("CREATE FUNCTION `plus`")
    );
    let Some(ObjectDetails::Function(procedure)) =
        of("both_ways(a int, OUT b int)", ObjectKind::Function)
    else {
        panic!("a procedure")
    };
    assert_eq!(&*procedure.kind, "procedure");
    let Some(ObjectDetails::Trigger(trigger)) = of("stamp on orders", ObjectKind::Trigger) else {
        panic!("a trigger")
    };
    let sql = replace_trigger("main", &trigger.trigger.name, &trigger.trigger.statement);
    for part in sequelizer_sql::statements(sequelizer_sql::Dialect::MySql, &sql) {
        shop.run(&sql[part]);
    }
    let Some(ObjectDetails::Index(index)) = of("by_customer on orders", ObjectKind::Index) else {
        panic!("an index")
    };
    assert!(index.index.bytes > 0);
    let Some(ObjectDetails::Event(event)) = of("nightly", ObjectKind::Event) else {
        panic!("an event")
    };
    assert!(
        event.schedule.starts_with("every 1 day, from "),
        "{event:?}"
    );
    assert!(
        event.statement.starts_with("CREATE EVENT `nightly`"),
        "{event:?}"
    );
    assert!(of("gone", ObjectKind::View).is_none());
    if shop.server.engine() == Engine::MariaDb {
        shop.run("CREATE SEQUENCE s START WITH 5 INCREMENT BY 2");
        let Some(ObjectDetails::Sequences(all)) = of("s", ObjectKind::Sequence) else {
            panic!("a sequence")
        };
        assert_eq!((all[0].last_value, all[0].increment), (None, 2));
        let listed = shop.server.objects().unwrap();
        assert!(
            listed
                .objects()
                .iter()
                .any(|o| o.kind == ObjectKind::Sequence)
        );
        assert!(
            shop.server
                .catalog()
                .unwrap()
                .get(&Name::new("main", "s"))
                .is_none()
        );
    }
}

fn key(shop: &Shop, table: &str) -> RowKey {
    shop.server
        .whole_table("main", table)
        .unwrap()
        .unwrap()
        .key
        .unwrap()
}

const fn query<'a>(table: &'a str, key: &'a RowKey, filters: &'a [Filter]) -> TableQuery<'a> {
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

fn at(page: &Page, row: usize, column: usize) -> &str {
    match page.cell(row, column) {
        Some(Cell::Text { text, .. }) => text,
        _ => "-",
    }
}

/// Rows in a column's order: by its values, not by the text a page shows,
/// and by their key where it is the same, so no row is on two pages.
#[test]
fn rows_come_in_a_columns_order() {
    let shop = Shop::with(
        "CREATE TABLE sales (id INT PRIMARY KEY, amount INT);
         INSERT INTO sales VALUES (1, 9), (2, 100), (3, 10), (4, 9)",
    );
    let key = key(&shop, "sales");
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
        let first = shop.server.table_rows(&query, 2, false).unwrap().first;
        let next = shop.server.table_page(&query, None, 2, 2, 2).unwrap();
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
fn rows_are_paged_along_the_key() {
    let shop = Shop::with(MADE);
    let orders = key(&shop, "orders");
    let q = query("orders", &orders, &[]);
    let rows = shop.server.table_rows(&q, 100, false).unwrap();
    assert_eq!((rows.columns.len(), &*rows.key_at), (8, &[8][..]));
    assert_eq!(at(&rows.first, 99, 0), "100");
    let last = at(&rows.first, 99, 8).into();
    let page = shop
        .server
        .table_page(&q, Some(&[last]), 50, 150, 10)
        .unwrap();
    assert_eq!(at(&page, 0, 0), "151");
    let newest = shop.server.table_rows(&q, 1, true).unwrap();
    assert_eq!(at(&newest.first, 0, 0), "900");

    // Two columns, and a long value cut but whole when asked for.
    let pairs = key(&shop, "pairs");
    let q = query("pairs", &pairs, &[]);
    let page = shop
        .server
        .table_page(&q, Some(&["1".into(), "a".into()]), 0, 1, 10)
        .unwrap();
    assert_eq!((page.rows(), at(&page, 0, 1)), (3, "b"));
    assert!(matches!(
        page.cell(1, 2),
        Some(Cell::Text { cut: true, .. })
    ));
    let whole = shop
        .server
        .row_value(&q, &["2".into(), "a".into()], "v")
        .unwrap();
    assert!(matches!(whole, RowValue::Text(text) if text.chars().count() == 9000));
    let null = shop
        .server
        .row_value(&q, &["3".into(), "c".into()], "v")
        .unwrap();
    assert!(matches!(null, RowValue::Null));
    let gone = shop
        .server
        .row_value(&q, &["9".into(), "c".into()], "v")
        .unwrap();
    assert!(matches!(gone, RowValue::Gone));
    assert!(
        shop.server
            .whole_table("main", "bare")
            .unwrap()
            .unwrap()
            .key
            .is_none()
    );

    let found = shop
        .server
        .referenced_row(
            "main",
            "customers",
            &[("id".into(), "int".into())],
            &["2".into()],
        )
        .unwrap()
        .unwrap();
    assert_eq!(found[1].1.as_deref(), Some("bo@x"));
}

/// What a table is split into, in the server's order; one split again is
/// one line, and one that isn't split has none.
#[test]
fn a_table_says_its_partitions() {
    let shop = Shop::with("CREATE TABLE plain (id INT NOT NULL)");
    shop.run(
        "CREATE TABLE views (id INT NOT NULL, at DATE NOT NULL) PARTITION BY RANGE COLUMNS (at) (
             PARTITION p9 VALUES LESS THAN ('2025-01-01'),
             PARTITION p10 VALUES LESS THAN ('2026-01-01'),
             PARTITION later VALUES LESS THAN (MAXVALUE))",
    );
    shop.run(
        "CREATE TABLE places (id INT NOT NULL, place INT NOT NULL)
             PARTITION BY LIST (place) SUBPARTITION BY HASH (id) SUBPARTITIONS 2 (
             PARTITION home VALUES IN (1, 2), PARTITION away VALUES IN (3))",
    );
    shop.run("CREATE TABLE spread (id INT NOT NULL) PARTITION BY HASH (id) PARTITIONS 3");
    let split = |table: &str| {
        let table = shop.server.whole_table("main", table).unwrap().unwrap();
        table.details.partitions
    };
    let said = |table: &str| {
        let split = split(table).unwrap();
        assert!(
            split
                .parts
                .iter()
                .all(|p| p.schema.is_none() && p.bytes > 0)
        );
        let parts = split.parts.into_iter();
        let parts: Vec<String> = parts
            .map(|p| format!("{}: {} {}", p.name, p.holds, p.by.unwrap_or_default()))
            .collect();
        (split.by.to_string(), parts.join("; "))
    };
    let (by, parts) = said("views");
    assert_eq!(by, "RANGE COLUMNS (at)");
    assert_eq!(
        parts,
        "p9: LESS THAN ('2025-01-01') ; p10: LESS THAN ('2026-01-01') ; \
         later: LESS THAN MAXVALUE "
    );
    let (by, parts) = said("places");
    assert_eq!(by, "LIST (place)");
    assert_eq!(parts, "home: IN (1,2) HASH (id); away: IN (3) HASH (id)");
    let (by, parts) = said("spread");
    assert_eq!(by, "HASH (id)");
    assert_eq!(parts, "p0:  ; p1:  ; p2:  ");
    assert_eq!(split("plain"), None);
}

fn filter(column: &str, type_name: &str, test: Test) -> Filter {
    Filter {
        column: column.into(),
        type_name: type_name.into(),
        test,
    }
}

#[test]
fn every_filter_keeps_what_it_says() {
    let shop = Shop::with(MADE);
    let orders = key(&shop, "orders");
    let count = |filters: &[Filter]| {
        shop.server
            .count_table(&query("orders", &orders, filters))
            .unwrap()
    };
    let total = |test| count(&[filter("total", "decimal(10,2)", test)]);
    assert_eq!(total(Test::Equals("7".into())), 1);
    assert_eq!(total(Test::NotEquals("7".into())), 899);
    assert_eq!(total(Test::Above("890".into())), 10);
    assert_eq!(total(Test::Below("10".into())), 9);
    assert_eq!(total(Test::AtLeast("890".into())), 11);
    assert_eq!(total(Test::AtMost("10".into())), 10);
    assert_eq!(total(Test::Contains("99".into())), 9);
    assert_eq!(total(Test::OneOf(["1".into(), "2".into()].into())), 2);
    assert_eq!(total(Test::OneOf(Box::default())), 0);
    let status = |test| count(&[filter("status", "enum('paid','open')", test)]);
    assert_eq!(status(Test::Equals("paid".into())), 300);
    let note = |test| count(&[filter("note", "varchar(20)", test)]);
    assert_eq!(note(Test::IsNull), 0);
    assert_eq!(note(Test::IsNotNull), 900);
    assert_eq!(note(Test::Equals("it's".into())), 900);
    let last = Test::InLast {
        amount: 2,
        unit: Unit::Day,
    };
    assert!(count(&[filter("placed_at", "datetime(3)", last)]) <= 900);

    let customers = key(&shop, "customers");
    let oslo = [filter(
        "meta",
        "json",
        Test::PathEquals {
            path: ["city".into()].into(),
            value: "Oslo".into(),
        },
    )];
    let member = [Member {
        name: "meta.tags.1".into(),
        column: "meta".into(),
        path: [Step::Key("tags".into()), Step::Index(1)].into(),
    }];
    let q = TableQuery {
        members: &member,
        ..query("customers", &customers, &oslo)
    };
    let rows = shop.server.table_rows(&q, 10, false).unwrap();
    assert_eq!(rows.first.rows(), 1);
    assert_eq!(at(&rows.first, 0, 4), "b");

    let mine = [filter("id", "bigint unsigned", Test::Below("9".into()))];
    let plan = shop
        .server
        .plan_rows(&query("orders", &orders, &mine))
        .unwrap();
    assert_eq!((plan.rows, plan.index.as_deref()), (8, Some("PRIMARY")));
    let above = [filter("ratio", "double", Test::Above("1".into()))];
    let plan = shop
        .server
        .plan_rows(&query("orders", &orders, &above))
        .unwrap();
    assert_eq!((plan.rows, plan.index), (893, None));
}

fn edit(shop: &Shop, table: &str, make: impl FnOnce(&mut Edits)) -> Applied {
    let row_key = key(shop, table);
    let mut edits = Edits::default();
    make(&mut edits);
    let types = shop.server.columns("main", table).unwrap();
    let types: Vec<(&str, &str)> = types.iter().map(|c| (&*c.name, &*c.type_name)).collect();
    let target = Target {
        schema: "main",
        table,
        key: &row_key,
        types: &types,
    };
    shop.server
        .apply_edits(&statements(&target, &edits).unwrap())
        .unwrap()
}

/// What the person has set in their session says nothing of the rows read
/// beside it: a key's text there would be another row's here.
#[test]
fn an_edit_is_of_the_row_seen_whatever_the_session_is_set_to() {
    let shop = Shop::with(
        "CREATE TABLE seen (at TIMESTAMP NOT NULL PRIMARY KEY, n INT);
         INSERT INTO seen VALUES ('2026-01-01 10:00:00', 1), ('2026-01-01 11:00:00', 2)",
    );
    let first = shop.rows("SELECT at FROM seen WHERE n = 1")[0][0].clone();
    shop.run("SET time_zone = '-01:00'");
    let key = first.unwrap();
    let did = edit(&shop, "seen", |e| e.toggle_delete(&[key.as_str()]));
    assert_eq!(did, Applied::Done { rows: 1 });
    assert_eq!(shop.rows("SELECT n FROM seen")[0][0].as_deref(), Some("2"));
}

#[test]
fn several_edits_are_refused_where_they_cant_be_taken_back() {
    let shop = Shop::with(
        "CREATE TABLE plain (id INT PRIMARY KEY, n INT) ENGINE = MyISAM;
         INSERT INTO plain VALUES (1, 1), (2, 2)",
    );
    let row_key = key(&shop, "plain");
    let mut edits = Edits::default();
    edits.set(&["1"], "n", Some("1"), Some("7"));
    let types = [("id", "int"), ("n", "int")];
    let target = Target {
        schema: "main",
        table: "plain",
        key: &row_key,
        types: &types,
    };
    let one = statements(&target, &edits).unwrap();
    edits.set(&["2"], "n", Some("not as it is"), Some("7"));
    let two = statements(&target, &edits).unwrap();
    assert!(shop.server.apply_edits(&two).is_err());
    assert_eq!(
        shop.rows("SELECT n FROM plain WHERE id = 1")[0][0].as_deref(),
        Some("1")
    );
    assert_eq!(
        shop.server.apply_edits(&one).unwrap(),
        Applied::Done { rows: 1 }
    );
}

#[test]
fn edits_change_one_row_or_nothing() {
    let shop = Shop::with(MADE);
    let done = Applied::Done { rows: 1 };
    let ratio = shop.rows("SELECT ratio FROM orders WHERE id = 7")[0][0].clone();
    for (column, was, to) in [
        // First: each change after sets it to now.
        (
            "placed_at",
            Some("2026-01-01 07:00:00.000"),
            "2026-02-01 00:00:00.5",
        ),
        ("total", Some("7.00"), "11.25"),
        ("status", Some("open"), "paid"),
        ("note", Some("it's"), "a\\b'c"),
        ("ratio", ratio.as_deref(), "0.3"),
    ] {
        let did = edit(&shop, "orders", |e| e.set(&["7"], column, was, Some(to)));
        assert_eq!(did, done, "{column}");
    }
    // Saved as it was: a change of nothing is still the row found.
    let row = shop.rows("SELECT total, status, note, ratio FROM orders WHERE id = 7");
    assert_eq!(
        row[0].iter().flatten().collect::<Vec<_>>(),
        ["11.25", "paid", "a\\b'c", "0.3"]
    );
    let json = "{\"city\": \"Oslo\", \"tags\": [\"a\", \"b\"]}";
    let did = edit(&shop, "customers", |e| {
        e.set(&["1"], "meta", Some(json), Some("{\"a\": 1}"));
    });
    assert_eq!(did, done);
    // Another's change since, even in the case of a letter.
    let did = edit(&shop, "orders", |e| {
        e.set(&["7"], "note", Some("A\\b'c"), Some("z"));
    });
    assert_eq!(did, Applied::Refused(Refusal::Stale { statement: 0 }));
    // One that breaks a rule undoes the one before.
    let did = edit(&shop, "orders", |e| {
        e.set(&["1"], "total", Some("1.00"), Some("5"));
        e.set(&["2"], "total", Some("2.00"), Some("-5"));
    });
    assert!(matches!(
        did,
        Applied::Refused(Refusal::Server { statement: 1, .. })
    ));
    assert_eq!(
        shop.rows("SELECT total FROM orders WHERE id = 1")[0][0].as_deref(),
        Some("1.00")
    );
    shop.run("BEGIN");
    let did = edit(&shop, "orders", |e| e.toggle_delete(&["1"]));
    assert_eq!(did, Applied::Refused(Refusal::InTransaction));
    shop.run("ROLLBACK");
    assert_eq!(edit(&shop, "pairs", |e| e.toggle_delete(&["1", "a"])), done);
    let did = edit(&shop, "pairs", |e| {
        e.insert(vec![
            ("a".into(), Some("9".into())),
            ("b".into(), Some("q".into())),
        ]);
    });
    assert_eq!(did, done);
}

#[test]
fn a_table_is_written_out_a_part_at_a_time() {
    let shop = Shop::with(MADE);
    let orders = key(&shop, "orders");
    let q = query("orders", &orders, &[]);
    let columns: Vec<(Box<str>, Kind)> =
        vec![("id".into(), Kind::Number), ("note".into(), Kind::Text)];
    let part = shop
        .server
        .export_part(&q, None, 2, &columns, Export::Text(Format::Csv))
        .unwrap();
    assert_eq!(part.text.lines().count(), 3, "{}", part.text);
    let next = shop
        .server
        .export_part(&q, part.next.as_deref(), 2, &columns, Export::Insert)
        .unwrap();
    assert_eq!(
        next.text,
        "INSERT INTO orders (id, note) VALUES\n  (3, 'it''s'),\n  (4, 'it''s');\n"
    );
}

#[test]
fn a_profile_says_what_is_in_each_column() {
    let shop = Shop::with(MADE);
    let profile = shop.server.profile("main", "orders").unwrap();
    let of = |name: &str| profile.columns.iter().find(|c| &*c.name == name).unwrap();
    assert_eq!(of("status").common.len(), 2, "{:?}", of("status"));
    assert!(of("total").null_fraction < 0.001);
    assert!(format!("{:?}", of("total").spread).starts_with("Numbers([1.0,"));
    assert!(format!("{:?}", of("placed_at").spread).starts_with("Times("));
    assert!(format!("{:?}", of("total").distinct).contains("900"));
    let common = shop
        .server
        .common_values("main", "orders", "status")
        .unwrap();
    assert_eq!(&*common[0].0, "open");
}
