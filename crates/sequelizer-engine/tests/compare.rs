use std::cmp::Ordering;

use sequelizer_engine::compare::{
    Column, Differs, KeyOrder, Line, Row, Shown, Tally, columns, key_order, rows, rows_in_order,
    tally,
};

fn column(name: &str, type_name: &str) -> Column {
    Column {
        name: name.into(),
        type_name: type_name.into(),
    }
}

fn row(key: &str, cells: &[Option<&str>]) -> Row {
    Row {
        key: Box::new([key.into()]),
        cells: cells.iter().map(|c| c.map(Box::from)).collect(),
    }
}

#[test]
fn columns_one_place_lacks_or_types_differently_are_found() {
    let staging = [
        column("id", "bigint"),
        column("status", "text"),
        column("total", "integer"),
    ];
    let production = [
        column("id", "bigint"),
        column("total", "bigint"),
        column("status", "text"),
        column("refund", "bigint"),
    ];
    let compared = columns(&staging, &production);
    assert_eq!(
        compared.shown,
        [
            Shown {
                name: "id".into(),
                left: Some(0),
                right: Some(0)
            },
            Shown {
                name: "status".into(),
                left: Some(1),
                right: Some(2)
            },
            Shown {
                name: "total".into(),
                left: Some(2),
                right: Some(1)
            },
            Shown {
                name: "refund".into(),
                left: None,
                right: Some(3)
            },
        ]
    );
    assert_eq!(
        compared.differ,
        [
            (
                "total".into(),
                Differs::Type {
                    left: "integer".into(),
                    right: "bigint".into()
                }
            ),
            ("refund".into(), Differs::OnlyRight("bigint".into())),
        ]
    );
    assert_eq!(compared.matching, 2);
    let staging_only = columns(&production, &staging[..1]);
    assert_eq!(
        staging_only.differ[0],
        ("total".into(), Differs::OnlyLeft("bigint".into()))
    );
}

#[test]
fn the_newest_rows_are_matched_by_key_and_each_difference_marked() {
    let staging_columns = [column("id", "bigint"), column("status", "text")];
    let production_columns = [
        column("id", "bigint"),
        column("status", "text"),
        column("refund", "bigint"),
    ];
    let compared = columns(&staging_columns, &production_columns);
    // Production has 12 that staging lacks; 11 differs; staging's 8 is
    // older than any kept.
    let staging = [
        row("11", &[Some("11"), Some("paid")]),
        row("10", &[Some("10"), Some("paid")]),
        row("9", &[Some("9"), None]),
        row("8", &[Some("8"), Some("paid")]),
    ];
    let production = [
        row("12", &[Some("12"), Some("paid"), Some("0")]),
        row("11", &[Some("11"), Some("refunded"), Some("45")]),
        row("10", &[Some("10"), Some("paid"), Some("0")]),
        row("9", &[Some("9"), None, None]),
    ];
    let lines = rows(&compared, &staging, &production, 4, &[KeyOrder::Number]);
    assert_eq!(
        lines,
        [
            Line {
                left: None,
                right: Some(0),
                differs: Box::new([false, false, false])
            },
            Line {
                left: Some(0),
                right: Some(1),
                // A column only one place has is never a difference.
                differs: Box::new([false, true, false])
            },
            Line {
                left: Some(1),
                right: Some(2),
                differs: Box::new([false, false, false])
            },
            Line {
                left: Some(2),
                right: Some(3),
                // Null and null are the same.
                differs: Box::new([false, false, false])
            },
        ]
    );
    assert_eq!(
        tally(&lines),
        Tally {
            only_left: 0,
            only_right: 1,
            differ: 1,
            same: 2
        }
    );
    // Fewer rows than asked for: every one is lined up.
    assert_eq!(
        rows(&compared, &staging[..1], &[], 8, &[KeyOrder::Number]).len(),
        1
    );
    assert_eq!(rows(&compared, &[], &[], 8, &[KeyOrder::Number]), []);
}

#[test]
fn keys_order_as_the_server_reads_them() {
    use KeyOrder::{Bytes, Number};
    let key = |parts: &[&str]| -> Box<[Box<str>]> { parts.iter().map(|p| Box::from(*p)).collect() };
    assert_eq!(
        key_order(&key(&["90"]), &key(&["100"]), &[Number]),
        Ordering::Less
    );
    assert_eq!(
        key_order(&key(&["-5"]), &key(&["3"]), &[Number]),
        Ordering::Less
    );
    // A text key of digits orders by its bytes, as "C" does: "9" after "10".
    assert_eq!(
        key_order(&key(&["9"]), &key(&["10"]), &[Bytes]),
        Ordering::Greater
    );
    // Bytes, not a language's order: "Z" before "a", "é" after "z".
    assert_eq!(
        key_order(&key(&["Z"]), &key(&["a"]), &[Bytes]),
        Ordering::Less
    );
    assert_eq!(
        key_order(&key(&["é"]), &key(&["z"]), &[Bytes]),
        Ordering::Greater
    );
    assert_eq!(
        key_order(&key(&["eu", "2"]), &key(&["eu", "10"]), &[Bytes, Number]),
        Ordering::Less
    );
    assert_eq!(
        key_order(&key(&["9.5"]), &key(&["10.25"]), &[Number]),
        Ordering::Less
    );
    assert_eq!(KeyOrder::of("numeric(12,2)"), Number);
    assert_eq!(KeyOrder::of("bigint"), Number);
    assert_eq!(KeyOrder::of("character varying(20)"), Bytes);
    assert_eq!(KeyOrder::of("uuid"), Bytes);
}

#[test]
fn a_query_s_rows_are_set_side_by_side_in_order() {
    let compared = columns(&[column("n", "integer")], &[column("n", "integer")]);
    let left = [row("", &[Some("1")]), row("", &[Some("2")])];
    let right = [
        row("", &[Some("1")]),
        row("", &[Some("3")]),
        row("", &[Some("4")]),
    ];
    let lines = rows_in_order(&compared, &left, &right, 8);
    assert_eq!(
        lines,
        [
            Line {
                left: Some(0),
                right: Some(0),
                differs: Box::new([false])
            },
            Line {
                left: Some(1),
                right: Some(1),
                differs: Box::new([true])
            },
            Line {
                left: None,
                right: Some(2),
                differs: Box::new([false])
            },
        ]
    );
    assert_eq!(rows_in_order(&compared, &left, &right, 1).len(), 1);
}
