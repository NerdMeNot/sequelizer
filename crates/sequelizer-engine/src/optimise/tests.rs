use super::*;

const DAY: f64 = 86_400.0;

fn equal(column: &str, parameter: u32) -> Bound {
    Bound {
        column: column.into(),
        parameter: Some(parameter),
        side: Side::Equal,
    }
}

fn sorted(column: &str, descending: bool) -> Sorted {
    Sorted {
        column: column.into(),
        descending,
    }
}

fn orders() -> Table {
    Table {
        schema: "sales".into(),
        name: "orders".into(),
        rows: 790_214,
        bytes: 310 << 20,
        pages: 39_680,
        indexes: vec![index("orders_pkey", &["id"], true)],
        widths: vec![("customer_id".into(), 8), ("placed_at".into(), 8)],
        ..Table::default()
    }
}

fn index(name: &str, columns: &[&str], rule: bool) -> Index {
    Index {
        name: name.into(),
        columns: columns.iter().map(|&c| c.into()).collect(),
        whole: true,
        bytes: 24 << 20,
        rule,
        ..Index::default()
    }
}

/// `SELECT * FROM sales.orders WHERE customer_id = $1 ORDER BY placed_at DESC`,
/// 91,204 times a day at 31 ms.
fn by_customer() -> Query {
    Query {
        id: 1,
        sql: "SELECT * FROM sales.orders WHERE customer_id = $1 ORDER BY placed_at DESC".into(),
        calls: 91_204 * 7,
        total_ms: 91_204. * 7. * 31.,
        cost: 49_600.,
        scans: vec![whole(12., vec![equal("customer_id", 1)])],
        ..Query::default()
    }
}

fn whole(kept: f64, equals: Vec<Bound>) -> Scan {
    Scan {
        schema: "sales".into(),
        table: "orders".into(),
        whole: true,
        cost: 49_557.,
        kept,
        equals,
        order: vec![sorted("placed_at", true)],
        ..Scan::default()
    }
}

fn facts(queries: Vec<Query>, tables: Vec<Table>) -> Facts {
    Facts {
        span: 7. * DAY,
        busy_ms: queries.iter().map(|q| q.total_ms).sum(),
        queries,
        tables,
        counted: Some(94. * DAY),
    }
}

#[test]
fn a_table_read_whole_for_a_few_rows_wants_an_index() {
    let facts = facts(vec![by_customer()], vec![orders()]);
    let found = findings(&facts);
    let [finding] = &found[..] else {
        panic!("{found:?}");
    };
    assert_eq!(finding.title(), "Index orders by customer");
    assert_eq!(finding.key(), "index:sales.orders:customer_id");
    let What::Index(index) = &finding.what else {
        panic!("{finding:?}");
    };
    assert_eq!(
        index.columns,
        [sorted("customer_id", false), sorted("placed_at", true)]
    );
    // 28 bytes an entry, pages nine tenths full: about 24 MB.
    assert_eq!(index.bytes >> 20, 23);
    let helped = &index.helped[0];
    assert!(helped.then_ms < 0.2, "{helped:?}");
    assert_eq!(time_said(finding.saves_ms), "47 min");
    assert!(
        finding
            .explained()
            .contains("sorted by customer, newest first, takes")
    );
    assert_eq!(facts.queries[0].about(), "orders by customer");
}

#[test]
fn one_index_does_for_every_query_on_the_same_column() {
    let count = Query {
        id: 2,
        calls: 7_000,
        total_ms: 7_000. * 30.,
        cost: 49_600.,
        scans: vec![Scan {
            order: Vec::new(),
            ..whole(12., vec![equal("customer_id", 1)])
        }],
        ..Query::default()
    };
    let found = findings(&facts(vec![count, by_customer()], vec![orders()]));
    assert_eq!(found.len(), 1);
    let What::Index(index) = &found[0].what else {
        panic!();
    };
    // Shaped by the query that gains most.
    assert_eq!(index.columns.len(), 2);
    assert_eq!(
        index.helped.iter().map(|h| h.query).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(found[0].why().ends_with("1 more query gains too."));
}

#[test]
fn what_reads_much_of_a_table_or_has_its_index_is_left_alone() {
    let half = Query {
        scans: vec![whole(400_000., vec![equal("customer_id", 1)])],
        ..by_customer()
    };
    assert_eq!(findings(&facts(vec![half], vec![orders()])), []);

    let mut indexed = orders();
    indexed
        .indexes
        .push(index("by_customer", &["customer_id"], false));
    indexed.indexes[1].reads = 1;
    assert_eq!(
        findings(&facts(vec![by_customer()], vec![indexed.clone()])),
        []
    );
    // Half built, it is no index.
    indexed.indexes[1].whole = false;
    assert_eq!(
        findings(&facts(vec![by_customer()], vec![indexed])).len(),
        1
    );

    let small = Table {
        rows: 400,
        ..orders()
    };
    assert_eq!(findings(&facts(vec![by_customer()], vec![small])), []);
    let rare = Query {
        calls: 7,
        total_ms: 7. * 31.,
        ..by_customer()
    };
    assert_eq!(findings(&facts(vec![rare], vec![orders()])), []);
    // No calls, no cost, no table: nothing divides by zero.
    let nothing = Query {
        calls: 0,
        cost: 0.,
        ..by_customer()
    };
    assert_eq!(
        findings(&facts(vec![nothing, by_customer()], Vec::new())),
        []
    );
    assert_eq!(findings(&Facts::default()), []);
}

#[test]
fn a_function_hides_a_column_only_from_an_index_there_is() {
    let report = Query {
        id: 3,
        calls: 320 * 7,
        total_ms: 320. * 7. * 2_100.,
        cost: 60_000.,
        scans: vec![Scan {
            order: Vec::new(),
            hidden: vec![Hidden {
                column: "placed_at".into(),
                expression: "to_char(placed_at, 'YYYY-MM'::text)".into(),
                parameter: Some(1),
            }],
            ..whole(3_951., Vec::new())
        }],
        ..Query::default()
    };
    assert_eq!(findings(&facts(vec![report.clone()], vec![orders()])), []);
    let mut table = orders();
    table
        .indexes
        .push(index("orders_placed", &["placed_at"], false));
    table.indexes[1].reads = 9;
    let found = findings(&facts(vec![report], vec![table]));
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].title(),
        "Orders by placed can\u{2019}t use its index"
    );
    assert_eq!(found[0].why(), "to_char(placed_at) hides placed_at from it");
}

#[test]
fn indexes_nobody_reads_are_dropped_but_never_a_rule() {
    let mut table = orders();
    table.indexes.push(index("a", &["status"], false));
    table.indexes.push(index("b", &["box"], false));
    table.indexes.push(Index {
        bytes: 8_192,
        ..index("small", &["x"], false)
    });
    let mut facts = facts(Vec::new(), vec![table]);
    let found = findings(&facts);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title(), "Drop 2 indexes orders never uses");
    assert_eq!(found[0].gives_back(), 48 << 20);
    assert!(found[0].why().starts_with("Not read once in 94 days"));
    // Counted for too short a time to say, or nobody knows how long.
    facts.counted = Some(3. * DAY);
    assert_eq!(findings(&facts), []);
    facts.counted = None;
    assert_eq!(findings(&facts), []);
}

#[test]
fn many_dead_rows_want_a_vacuum() {
    let table = Table {
        rows: 82_000,
        dead: 18_000,
        vacuums_at: Some(0.2),
        ..orders()
    };
    let found = findings(&facts(Vec::new(), vec![table]));
    assert_eq!(found[0].why(), "18% of it is dead rows");
    assert!(found[0].explained().ends_with("by itself at 20%."));
    let few = Table {
        rows: 100,
        dead: 90,
        ..orders()
    };
    assert_eq!(findings(&facts(Vec::new(), vec![few])), []);
}

#[test]
fn times_are_said_in_one_figure() {
    let said: Vec<String> = [
        0.02, 0.4, 31., 2_100., 14_000., 2_760_000., 5_160_000., 7_200_000.,
    ]
    .into_iter()
    .map(time_said)
    .collect();
    assert_eq!(
        said,
        [
            "under 0.1 ms",
            "0.4 ms",
            "31 ms",
            "2.1 s",
            "14 s",
            "46 min",
            "1 h 26 min",
            "2 h"
        ]
    );
    assert_eq!(span_said(7. * DAY), "7 days");
    assert_eq!(span_said(3_700.), "1 hour");
}
