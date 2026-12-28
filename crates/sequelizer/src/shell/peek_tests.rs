//! The peek: what it shows for a cell (planned from the grid's rows and
//! the table's foreign keys, no server), and the popover driven as a
//! person would in GPUI's test window.

use std::sync::Arc;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, prelude::*, px};
use sequelizer_engine::Reference;
use sequelizer_engine::filter::{Filter, Test};
use sequelizer_engine::result::CELL_LIMIT;
use sequelizer_engine::result::{Page, ResultColumn};
use sequelizer_pg::keyset::KeyColumn;

use super::{Body, Cell, PeekEvent, PeekView, Plan, Pointed, plan};
use crate::db::{RowKey, TableSource};
use crate::grid::ResultGrid;

fn column(name: &str, type_name: &str) -> ResultColumn {
    ResultColumn {
        name: name.into(),
        type_name: type_name.into(),
        numeric: false,
        from: None,
    }
}

fn orders_key() -> Reference {
    Reference {
        constraint: "orders_customer_fk".into(),
        table: "shop.customers".into(),
        other_schema: "shop".into(),
        other_name: "customers".into(),
        columns: vec!["customer_id".into()],
        other_columns: vec!["id".into()],
        indexed: true,
    }
}

/// A grid holding two orders: the first with a customer, JSON and a note
/// too long for a page; the second with no customer.
fn grid(cx: &mut TestAppContext, keyed: bool) -> Entity<ResultGrid> {
    let long = "x".repeat(CELL_LIMIT + 10);
    let page = Page::from_cells(
        0,
        4,
        [
            Some("1"),
            Some("7"),
            Some(r#"{"device": {"os": "iOS"}}"#),
            Some(long.as_str()),
            Some("2"),
            None,
            Some("{}"),
            Some("short"),
        ],
    )
    .unwrap();
    let columns: Box<[ResultColumn]> = Box::new([
        column("id", "int8"),
        column("customer_id", "int8"),
        column("meta", "jsonb"),
        column("note", "text"),
    ]);
    let table = keyed.then(|| {
        let source = TableSource {
            dialect: sequelizer_engine::Dialect::Postgres,
            schema: "shop".into(),
            name: "orders".into(),
            key: RowKey {
                columns: vec![KeyColumn {
                    name: "id".into(),
                    type_name: "bigint".into(),
                }],
            },
            filters: Box::new([]),
            columns: None,
            members: Box::default(),
            order: None,
        };
        (Arc::new(source), Box::from([0]))
    });
    cx.new(|cx| {
        let mut grid = ResultGrid::new(cx);
        grid.hold(columns, page, table, cx);
        grid
    })
}

#[gpui::test]
fn a_cell_is_shown_for_what_it_is(cx: &mut TestAppContext) {
    let keyed = grid(cx, true);
    let references = [orders_key()];
    let planned = |row, column| keyed.read_with(cx, |g, _| plan(g, &references, row, column));
    // A foreign key: the row it points to, by the other end's columns,
    // and this table's rows that point there.
    assert_eq!(
        planned(0, 1),
        Some(Plan::Follow(Box::new(Pointed {
            schema: "shop".into(),
            name: "customers".into(),
            constraint: "orders_customer_fk".into(),
            columns: vec![("id".into(), "int8".into())],
            values: vec!["7".into()],
            here: vec![Filter {
                column: "customer_id".into(),
                type_name: "int8".into(),
                test: Test::Equals("7".into()),
            }],
        })))
    );
    // A key that is NULL points nowhere: it is shown as NULL.
    assert_eq!(planned(1, 1), Some(Plan::Show(Body::Null)));
    // JSON is laid out; a value the page cut is read again by its key.
    assert!(matches!(planned(0, 2), Some(Plan::Show(Body::Json(_)))));
    assert!(matches!(planned(0, 3), Some(Plan::Cut(Body::Text(_)))));
    assert_eq!(planned(1, 3), Some(Plan::Show(Body::Text("short".into()))));
    // A row not held, or no such column: nothing.
    assert_eq!(planned(5, 0), None);
    assert_eq!(planned(0, 9), None);

    // A statement's too is said to be only the start of it, and nothing
    // is followed.
    let result = grid(cx, false);
    let held = result.read_with(cx, |g, _| plan(g, &[], 0, 3));
    assert!(
        matches!(held, Some(Plan::Cut(Body::Text(t))) if t.len() < CELL_LIMIT + 10),
        "its start"
    );
    assert!(matches!(
        result.read_with(cx, |g, _| plan(g, &[], 0, 1)),
        Some(Plan::Show(Body::Text(_)))
    ));
}

fn bench<'a>(
    cx: &'a mut TestAppContext,
    body: Body,
    type_name: &'static str,
) -> (
    Entity<PeekView>,
    Entity<Vec<PeekEvent>>,
    &'a mut VisualTestContext,
) {
    cx.update(super::bind_keys);
    let (peek, cx) = cx.add_window_view(|_, cx| PeekView::new(cx));
    let events = cx.new(|_| Vec::new());
    cx.update(|window, cx| {
        // The handle the subscription keeps, to note each event.
        let noted = events.clone();
        cx.subscribe(&peek, move |_, event: &PeekEvent, cx| {
            noted.update(cx, |events, _| events.push(event.clone()));
        })
        .detach();
        peek.update(cx, |peek, cx| {
            let cell = Cell {
                dialect: sequelizer_engine::Dialect::Postgres,
                column: "meta",
                type_name,
                row: 48_117_703,
                anchor: point(px(40.), px(80.)),
                filterable: true,
                addable: false,
            };
            peek.show(&cell, body, None, window, cx);
        });
    });
    cx.run_until_parked();
    (peek, events, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn a_json_value_is_filtered_by_the_member_clicked(cx: &mut TestAppContext) {
    let body = PeekView::value_body("jsonb", Some(r#"{"device": {"os": "iOS"}, "n": 2}"#));
    let (peek, events, cx) = bench(cx, body, "jsonb");
    peek.read_with(cx, |peek, _| {
        assert_eq!(peek.title.as_ref(), "meta · row 48,117,703");
        assert_eq!(peek.note.as_ref(), "jsonb · 42 B");
    });
    // Line 2 is "os": its path is copied as SQL, and filtered by.
    click(cx, "peek-line-2");
    click(cx, "peek-copy");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("meta->'device'->>'os'")
    );
    click(cx, "peek-filter");
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [
            PeekEvent::Filter(vec![Filter {
                column: "meta".into(),
                type_name: "jsonb".into(),
                test: Test::PathEquals {
                    path: ["device".into(), "os".into()].into(),
                    value: "iOS".into(),
                },
            }]),
            PeekEvent::Closed,
        ]
    );
    assert!(!peek.read_with(cx, |peek, _| peek.open));
}

#[gpui::test]
fn a_container_is_not_filtered_by_and_escape_closes(cx: &mut TestAppContext) {
    let body = PeekView::value_body("jsonb", Some(r#"{"device": {"os": "iOS"}}"#));
    let (peek, events, cx) = bench(cx, body, "jsonb");
    // "device" is an object: its path is copied, there's no value to
    // filter by.
    click(cx, "peek-line-1");
    peek.read_with(cx, |peek, _| {
        assert_eq!(peek.chosen, Some(1));
        assert!(
            peek.chosen_line()
                .is_some_and(|(d, line)| d.scalar(line).is_none())
        );
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(events.read_with(cx, |e, _| e.clone()), [PeekEvent::Closed]);
    // Not JSON after all: shown as text.
    assert!(matches!(
        PeekView::value_body("jsonb", Some("{oops")),
        Body::Text(_)
    ));
}

fn customer() -> Body {
    let pointed = Pointed {
        schema: "shop".into(),
        name: "customers".into(),
        constraint: "orders_customer_fk".into(),
        columns: vec![("id".into(), "int8".into())],
        values: vec!["7".into()],
        here: vec![Filter {
            column: "customer_id".into(),
            type_name: "int8".into(),
            test: Test::Equals("7".into()),
        }],
    };
    Body::Row {
        pointed: Box::new(pointed),
        row: Some(vec![
            ("id".into(), Some("7".into())),
            ("email".into(), Some("a@example.com".into())),
        ]),
    }
}

#[gpui::test]
fn a_foreign_key_opens_the_row_it_points_to(cx: &mut TestAppContext) {
    let (_, events, cx) = bench(cx, customer(), "int8");
    click(cx, "peek-open");
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [
            PeekEvent::Open {
                schema: "shop".into(),
                name: "customers".into(),
                filters: vec![Filter {
                    column: "id".into(),
                    type_name: "int8".into(),
                    test: Test::Equals("7".into()),
                }],
            },
            PeekEvent::Closed,
        ]
    );
}

#[gpui::test]
fn a_foreign_key_finds_the_rows_here_that_share_it(cx: &mut TestAppContext) {
    let (_, events, cx) = bench(cx, customer(), "int8");
    click(cx, "peek-here");
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [
            PeekEvent::Filter(vec![Filter {
                column: "customer_id".into(),
                type_name: "int8".into(),
                test: Test::Equals("7".into()),
            }]),
            PeekEvent::Closed,
        ]
    );
}
