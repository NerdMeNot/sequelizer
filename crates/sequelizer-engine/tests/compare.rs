use std::cmp::Ordering;

use sequelizer_engine::compare::{
    Column, Differs, Line, Row, Shown, columns, key_order, rows, tally,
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
    let lines = rows(&compared, &staging, &production, 4);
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
    assert_eq!(tally(&lines), (1, 1, 2));
    // Fewer rows than asked for: every one is lined up.
    assert_eq!(rows(&compared, &staging[..1], &[], 8).len(), 1);
    assert_eq!(rows(&compared, &[], &[], 8), []);
}

#[test]
fn keys_order_numbers_by_value_and_the_rest_by_text() {
    let key = |parts: &[&str]| -> Box<[Box<str>]> { parts.iter().map(|p| Box::from(*p)).collect() };
    assert_eq!(key_order(&key(&["90"]), &key(&["100"])), Ordering::Less);
    assert_eq!(key_order(&key(&["-5"]), &key(&["3"])), Ordering::Less);
    assert_eq!(key_order(&key(&["b"]), &key(&["a"])), Ordering::Greater);
    assert_eq!(
        key_order(&key(&["eu", "2"]), &key(&["eu", "10"])),
        Ordering::Less
    );
    assert_eq!(
        key_order(&key(&["eu", "2"]), &key(&["eu", "2"])),
        Ordering::Equal
    );
}
