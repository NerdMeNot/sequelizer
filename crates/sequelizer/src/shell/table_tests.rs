//! The table view driven as a person would, in GPUI's test window:
//! sub-tabs clicked, the DDL copied and opened, a neighbour on Relations
//! pressed, an unused index's DROP drafted.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, prelude::*};
use sequelizer_engine::{
    About, ColumnDetail, Dependency, Index, IndexKind, Reference, Shape, TableDetails,
};

use super::{Opened, Read, Sub, TableEvent, TableView, relations};
use crate::db::TableRead;
use crate::grid::ResultGrid;

pub(super) fn column(name: &str, type_name: &str) -> ColumnDetail {
    ColumnDetail {
        name: name.into(),
        type_name: type_name.into(),
        nullable: false,
        default: None,
        comment: None,
        null_fraction: None,
        distinct: None,
        readable: true,
        updatable: true,
    }
}

fn index(name: &str, kind: IndexKind, constraint: bool, scans: u64) -> Index {
    Index {
        name: name.into(),
        definition: "btree (status)".into(),
        statement: format!("CREATE INDEX {name} ON shop.orders USING btree (status)").into(),
        kind,
        constraint,
        valid: true,
        bytes: 8_192,
        scans: Some(scans),
        last_used: None,
    }
}

fn dependency(kind: &str, name: &str, via: &str) -> Dependency {
    Dependency {
        kind: kind.into(),
        name: name.into(),
        via: via.into(),
    }
}

/// A key of `name` that points to the orders table.
fn pointing(name: &str) -> Reference {
    Reference {
        constraint: format!("{name}_order_id_fkey").into(),
        table: name.into(),
        other_schema: "shop".into(),
        other_name: name.into(),
        columns: vec!["id".into()],
        other_columns: vec!["order_id".into()],
        indexed: true,
    }
}

/// `shop.orders` as the catalog might describe it: two columns, a key,
/// one index in use and one never scanned.
pub(super) fn orders() -> TableRead {
    orders_with(vec![column("id", "bigint"), column("status", "text")], None)
}

/// The orders table with these columns and key.
fn orders_with(
    columns: Vec<ColumnDetail>,
    key: Option<sequelizer_pg::keyset::RowKey>,
) -> TableRead {
    TableRead::made("shop", "orders", made_of(columns, key))
}

/// As the driver reads it.
fn made_of(
    columns: Vec<ColumnDetail>,
    key: Option<sequelizer_pg::keyset::RowKey>,
) -> sequelizer_pg::table::Table {
    let collations = vec![None; columns.len()];
    let details = TableDetails {
        about: About {
            owner: "app_owner".into(),
            comment: None,
            shape: Shape::Plain,
            rows: Some(400),
            heap_bytes: 32_768,
            index_bytes: 24_576,
            toast_bytes: 0,
            stats_since: None,
            dead_rows: Some(21),
            live_rows: Some(979),
            vacuumed: None,
            analyzed: None,
            tablespace: None,
        },
        columns,
        constraints: Vec::new(),
        indexes: vec![
            index("orders_pkey", IndexKind::Primary, true, 0),
            index("orders_placed_idx", IndexKind::Plain, false, 12),
            index("orders_status_idx", IndexKind::Plain, false, 0),
            index("orders_code_key", IndexKind::Unique, true, 0),
        ],
        points_to: Vec::new(),
        pointed_from: vec![pointing("refunds"), pointing("shipments")],
        triggers: Vec::new(),
        row_security: false,
        writes: sequelizer_engine::Writes {
            insert: true,
            delete: true,
        },
        policies: Vec::new(),
        grants: Vec::new(),
        depends_on: vec![dependency(
            "table",
            "shop.customers",
            "constraint orders_customer_fk",
        )],
        used_by: vec![dependency("view", "shop.paid", "column status")],
        partitions: None,
        part_of: None,
    };
    sequelizer_pg::table::Table {
        details,
        shapes: sequelizer_pg::table::Shapes {
            collations,
            ..Default::default()
        },
        key,
    }
}

/// The view in a window, its details read, with every event it emits.
fn bench(
    cx: &mut TestAppContext,
) -> (
    Entity<TableView>,
    Entity<Vec<TableEvent>>,
    &mut VisualTestContext,
) {
    bench_with(cx, orders(), None)
}

/// The view of `table` in a window; `confirm` is the connection's name on
/// production.
fn bench_with<'a>(
    cx: &'a mut TestAppContext,
    table: TableRead,
    confirm: Option<&'static str>,
) -> (
    Entity<TableView>,
    Entity<Vec<TableEvent>>,
    &'a mut VisualTestContext,
) {
    cx.update(crate::editor::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let grid = cx.new(|cx| ResultGrid::new(cx));
        let mut view = TableView::new(
            Opened {
                schema: "shop",
                name: "orders",
                grid,
                source: crate::editor::Source::default(),
                confirm: confirm.map(Into::into),
                uses: cx.new(|_| super::super::uses::Uses::default()),
                can: sequelizer_engine::Engine::Postgres
                    .capabilities(sequelizer_engine::Version::new(17, 0)),
                saved: None,
            },
            window,
            cx,
        );
        // A table opens on its columns; these benches test Data.
        assert_eq!(view.shown, Sub::Structure);
        view.read = Read::Ready(Box::new(table));
        view.shown = Sub::Data;
        view
    });
    let events = cx.new(|_| Vec::new());
    cx.update(|_, cx| {
        // The handle the subscription keeps, to note each event.
        let noted = events.clone();
        cx.subscribe(&view, move |_, event: &TableEvent, cx| {
            noted.update(cx, |events, _| events.push(event.clone()));
        })
        .detach();
    });
    cx.run_until_parked();
    (view, events, cx)
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn clicking_a_sub_tab_shows_it(cx: &mut TestAppContext) {
    let (view, _, cx) = bench(cx);
    assert!(cx.debug_bounds("sub-Partitions").is_none(), "it has none");
    for (selector, sub) in [
        ("sub-Structure", Sub::Structure),
        ("sub-Indexes", Sub::Indexes),
        ("sub-Relations", Sub::Relations),
        ("sub-DDL", Sub::Ddl),
        ("sub-Meaning", Sub::Meaning),
        ("sub-Data", Sub::Data),
    ] {
        click(selector, cx);
        assert_eq!(view.read_with(cx, |view, _| view.shown), sub, "{selector}");
    }
    // The rest are under More, which then says which one is shown.
    click("sub-More", cx);
    click("sub-Grants", cx);
    assert_eq!(view.read_with(cx, |view, _| view.shown), Sub::Grants);
    assert_eq!(view.read_with(cx, |view, _| view.menu), None);
}

/// Going from table to table for their rows takes one press each: once Data
/// is asked for, the next table opens on it, and Structure brings it back.
#[gpui::test]
fn the_next_table_opens_on_the_tab_pressed_last(cx: &mut TestAppContext) {
    let (_, _, cx) = bench(cx);
    let next = |cx: &mut VisualTestContext| cx.read(super::opens_on);
    assert_eq!(next(cx), Sub::Structure);
    click("sub-Data", cx);
    assert_eq!(next(cx), Sub::Data);
    // A look at its indexes isn't a wish to start there.
    click("sub-Indexes", cx);
    assert_eq!(next(cx), Sub::Data);
    click("sub-Structure", cx);
    assert_eq!(next(cx), Sub::Structure);
}

/// A partitioned table has a tab for what it is split into, and a
/// partition that is a table opens.
#[gpui::test]
fn a_partition_opens_from_its_table(cx: &mut TestAppContext) {
    use sequelizer_engine::{Partition, Partitions};

    let part = |name: &str, schema: Option<&str>| Partition {
        schema: schema.map(Into::into),
        name: name.into(),
        holds: "FROM (1) TO (2)".into(),
        by: None,
        rows: None,
        bytes: 8192,
    };
    let mut table = made_of(vec![column("id", "bigint")], None);
    table.details.partitions = Some(Partitions {
        by: "RANGE (id)".into(),
        parts: vec![part("orders_1", Some("shop")), part("p2", None)],
    });
    let table = TableRead::made("shop", "orders", table);
    let (_, events, cx) = bench_with(cx, table, None);
    click("sub-Partitions", cx);
    assert!(cx.debug_bounds("partition-1").is_none(), "not a table");
    click("partition-0", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::Open {
            schema: "shop".into(),
            name: "orders_1".into()
        }]
    );
}

#[gpui::test]
fn the_ddl_is_copied_and_opened_whole(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(cx);
    click("sub-DDL", cx);
    let script = view.read_with(cx, |view, _| {
        view.ddl
            .script
            .as_ref()
            .map_or_default(|script| script.text.clone())
    });
    assert!(script.contains("CREATE INDEX orders_status_idx"));

    click("ddl-copy", cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_ref(), Some(&script));

    click("ddl-open", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::OpenSql(script)]
    );
}

#[gpui::test]
fn only_an_unused_index_no_constraint_needs_gets_a_drafted_drop(cx: &mut TestAppContext) {
    let (_, events, cx) = bench(cx);
    click("sub-Indexes", cx);
    // The key and the unique index were never scanned either, but
    // dropping them would change what the table allows. (GPUI keeps every
    // bound ever drawn in a test window: none means never drawn.)
    assert!(cx.debug_bounds("draft-drop-1").is_none());
    click("draft-drop-0", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::OpenSql(
            "DROP INDEX CONCURRENTLY shop.orders_status_idx;".to_owned()
        )]
    );
}

#[gpui::test]
fn a_filter_applied_over_data_asks_for_the_rows_again(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(cx);
    let bar = view.read_with(cx, |view, _| view.filters.clone());
    bar.update(cx, |bar, cx| {
        bar.add(
            vec![sequelizer_engine::filter::Filter {
                column: "status".into(),
                type_name: "text".into(),
                test: sequelizer_engine::filter::Test::Equals("paid".into()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::Filtered]
    );
}

/// A table opened from a peek starts with its filters, read with its
/// first rows (no read asked for before the details come); filters added
/// from a peek ask for the rows again, once for several, and show Data.
#[gpui::test]
fn a_peeks_filters_are_kept_until_the_rows_are_read_or_read_again(cx: &mut TestAppContext) {
    use sequelizer_engine::filter::{Filter, Test};

    let (view, events, cx) = bench(cx);
    let by = |column: &str, value: &str| Filter {
        column: column.into(),
        type_name: "bigint".into(),
        test: Test::Equals(value.into()),
    };
    view.update(cx, |view, cx| {
        view.preset_filters(vec![by("id", "7")], cx);
    });
    cx.run_until_parked();
    assert_eq!(events.read_with(cx, |e, _| e.clone()), []);
    let filters = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| view.filters.read(cx).filters().to_vec())
    };
    assert_eq!(filters(cx), [by("id", "7")]);

    view.update(cx, |view, cx| {
        view.show(Sub::Ddl, cx);
        view.add_filters(vec![by("customer_id", "3"), by("id", "9")], cx);
    });
    cx.run_until_parked();
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::Filtered]
    );
    assert_eq!(
        filters(cx),
        [by("id", "7"), by("customer_id", "3"), by("id", "9")]
    );
    assert_eq!(view.read_with(cx, |view, _| view.shown), Sub::Data);
}

/// A login that may read only some columns is told so, and sees those
/// once it asks; with no key it may read, they open as a statement.
#[gpui::test]
fn a_login_that_may_read_some_columns_is_told_and_shown_those(cx: &mut TestAppContext) {
    use sequelizer_pg::keyset::{KeyColumn, RowKey};

    let hidden = |name: &str, type_name: &str| ColumnDetail {
        readable: false,
        updatable: false,
        ..column(name, type_name)
    };
    let columns = || {
        vec![
            column("id", "bigint"),
            column("brand", "text"),
            hidden("number", "text"),
            column("last4", "text"),
        ]
    };
    let key = |name: &str| RowKey {
        columns: vec![KeyColumn {
            name: name.into(),
            type_name: "bigint".into(),
        }],
    };
    let (view, events, cx) = bench(cx);
    view.update(cx, |view, cx| {
        view.read = Read::Ready(Box::new(orders_with(columns(), Some(key("id")))));
        cx.notify();
    });
    cx.run_until_parked();
    let source = view.read_with(cx, |view, _| view.table().and_then(TableRead::source));
    assert_eq!(
        source.and_then(|s| s.columns).as_deref(),
        Some(&["id".into(), "brand".into(), "last4".into()][..])
    );
    click("denied-show", cx);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::Filtered]
    );
    assert!(view.read_with(cx, |view, _| view.see_readable));

    // The key is hidden too: the readable columns open as a statement.
    view.update(cx, |view, cx| {
        view.see_readable = false;
        view.read = Read::Ready(Box::new(orders_with(columns(), Some(key("number")))));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.table().and_then(TableRead::source))
            .is_none()
    );
    click("denied-show", cx);
    assert_eq!(
        events.read_with(cx, |e, _| e.last().cloned()),
        Some(TableEvent::OpenSql(
            r#"SELECT "id", "brand", "last4" FROM "shop"."orders""#.to_owned()
        ))
    );
    click("denied-who", cx);
    assert_eq!(view.read_with(cx, |view, _| view.shown), Sub::Grants);
}

/// A filter's value the statistics don't list is called out, with the
/// listed value most like it; one they list, or no statistics, isn't.
#[test]
fn a_value_the_statistics_dont_list_is_explained() {
    use sequelizer_engine::filter::{Filter, Test};

    let filter = Filter {
        column: "status".into(),
        type_name: "text".into(),
        test: Test::Equals("canceled".into()),
    };
    let common: Vec<(Box<str>, f32)> = vec![
        ("paid".into(), 0.5),
        ("cancelled".into(), 0.3),
        ("held".into(), 0.2),
    ];
    let found = super::unlisted(1, filter.clone(), "canceled", &common).unwrap();
    assert_eq!((found.at, found.listed), (1, 3));
    assert!((found.covered - 1.0).abs() < 1e-6);
    assert_eq!(found.closest.as_deref(), Some("cancelled"));
    assert!(super::unlisted(0, filter.clone(), "paid", &common).is_none());
    assert!(super::unlisted(0, filter.clone(), "canceled", &[]).is_none());
    let far = super::unlisted(0, filter, "on_hold", &common).unwrap();
    assert_eq!(far.closest, None);
}

/// With no rows, "Use status = cancelled" puts that value in the
/// filter's place and "Clear filters" removes them all; each reads again.
#[gpui::test]
fn no_rows_offers_the_likely_value_and_clearing(cx: &mut TestAppContext) {
    use sequelizer_engine::filter::{Filter, Test};

    let (view, events, cx) = bench(cx);
    let status = |value: &str| Filter {
        column: "status".into(),
        type_name: "text".into(),
        test: Test::Equals(value.into()),
    };
    view.update(cx, |view, cx| {
        view.filters
            .update(cx, |bar, cx| bar.preset(vec![status("canceled")], cx));
        let common: Vec<(Box<str>, f32)> = vec![("cancelled".into(), 1.0)];
        view.nothing = Some(super::Nothing {
            unlisted: super::unlisted(0, status("canceled"), "canceled", &common),
            _reading: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    click("nothing-use", cx);
    let filters = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| v.filters.read(cx).filters().to_vec())
    };
    assert_eq!(filters(cx), [status("cancelled")]);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::Filtered]
    );
    click("nothing-clear", cx);
    assert_eq!(filters(cx), []);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::Filtered, TableEvent::Filtered]
    );
}

/// Orders with a key, a nullable note and a total the login may only
/// read, two rows of them held in Data, editable as the catalog allows.
fn editing<'a>(
    cx: &'a mut TestAppContext,
    confirm: Option<&'static str>,
) -> (
    Entity<TableView>,
    Entity<Vec<TableEvent>>,
    &'a mut VisualTestContext,
) {
    editing_with(cx, confirm, None)
}

/// [`editing`], with a comment on the note column.
fn editing_with<'a>(
    cx: &'a mut TestAppContext,
    confirm: Option<&'static str>,
    note_comment: Option<&str>,
) -> (
    Entity<TableView>,
    Entity<Vec<TableEvent>>,
    &'a mut VisualTestContext,
) {
    use std::sync::Arc;

    use gpui::Focusable as _;

    use sequelizer_engine::result::{Page, ResultColumn};
    use sequelizer_pg::keyset::{KeyColumn, RowKey};

    use crate::db::TableSource;

    let key = RowKey {
        columns: vec![KeyColumn {
            name: "id".into(),
            type_name: "bigint".into(),
        }],
    };
    let note = ColumnDetail {
        nullable: true,
        comment: note_comment.map(Into::into),
        ..column("note", "text")
    };
    let total = ColumnDetail {
        updatable: false,
        ..column("total", "numeric(10,2)")
    };
    let table = orders_with(
        vec![
            column("id", "bigint"),
            column("status", "text"),
            note,
            total,
        ],
        Some(key.clone()),
    );
    cx.update(|cx| {
        crate::grid::bind_keys(cx);
        crate::field::bind_keys(cx);
    });
    let (view, events, cx) = bench_with(cx, table, confirm);
    let result = |name: &str| ResultColumn {
        name: name.into(),
        type_name: "text".into(),
        numeric: false,
        from: None,
    };
    let page = Page::from_cells(
        0,
        4,
        [
            Some("1"),
            Some("pending"),
            None,
            Some("10.00"),
            Some("2"),
            Some("paid"),
            Some("hi"),
            Some("20.00"),
        ],
    )
    .unwrap();
    let source = TableSource {
        dialect: sequelizer_engine::Dialect::Postgres,
        schema: "shop".into(),
        name: "orders".into(),
        key,
        filters: Box::new([]),
        columns: None,
        members: Box::default(),
        order: None,
    };
    view.update_in(cx, |view, window, cx| {
        let editable = super::review::editable(view.table().unwrap().details());
        view.grid.update(cx, |grid, cx| {
            grid.hold(
                Box::new([
                    result("id"),
                    result("status"),
                    result("note"),
                    result("total"),
                ]),
                page,
                Some((Arc::new(source), Box::new([0]))),
                cx,
            );
            grid.set_editable(editable, cx);
        });
        view.grid.read(cx).focus_handle(cx).focus(window, cx);
        view.login = "shop_app".into();
    });
    cx.run_until_parked();
    (view, events, cx)
}

fn explanation(view: &Entity<TableView>, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        view.grid.read(cx).explanation().map(str::to_owned)
    })
}

/// Enter types a new value into a cell, Esc drops it; ⌫ makes a cell
/// NULL and ⌘⌫ marks the row to be deleted; what can't be changed says
/// why, under the cell.
#[gpui::test]
fn cells_take_new_values_and_say_why_when_they_cant(cx: &mut TestAppContext) {
    let (view, _, cx) = editing(cx, None);
    let value = |column: &str, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.grid
                .read(cx)
                .edits()
                .value(&["1"], column)
                .map(|v| v.map(str::to_owned))
        })
    };

    // The first arrow selects the first cell; the next moves to status.
    cx.simulate_keystrokes("right right enter cmd-a");
    cx.simulate_input("cancelled");
    cx.simulate_keystrokes("enter");
    assert_eq!(value("status", cx), Some(Some("cancelled".to_owned())));

    // Typed and then dropped.
    cx.simulate_keystrokes("enter cmd-a");
    cx.simulate_input("refunded");
    cx.simulate_keystrokes("escape");
    assert_eq!(value("status", cx), Some(Some("cancelled".to_owned())));

    // Status may not be NULL; the note may.
    cx.simulate_keystrokes("backspace");
    assert_eq!(
        explanation(&view, cx).as_deref(),
        Some("status may not be NULL.")
    );
    cx.simulate_keystrokes("down right backspace");
    assert_eq!(
        view.read_with(cx, |v, cx| v
            .grid
            .read(cx)
            .edits()
            .value(&["2"], "note")
            .map(|v| v.is_none())),
        Some(true)
    );

    // The login may read the total, not change it.
    cx.simulate_keystrokes("right enter");
    assert_eq!(
        explanation(&view, cx).as_deref(),
        Some("shop_app may read total but not change it. Grants shows who may.")
    );

    // The second row goes; then a new value for it is refused.
    cx.simulate_keystrokes("cmd-backspace");
    assert!(view.read_with(cx, |v, cx| v.grid.read(cx).edits().deleted(&["2"])));
    cx.simulate_keystrokes("left left enter");
    assert_eq!(
        explanation(&view, cx).as_deref(),
        Some("This row is to be deleted. ⌘⌫ keeps it.")
    );
    let counts = view.read_with(cx, |v, cx| v.grid.read(cx).edits().counts());
    assert_eq!((counts.edits(), counts.rows()), (2, 2));
}

/// The rows are read again, in another order, while a value is typed: it is
/// still for the row it was typed in.
#[gpui::test]
fn a_value_goes_to_the_row_it_was_typed_in(cx: &mut TestAppContext) {
    let (view, _, cx) = editing(cx, None);
    cx.simulate_keystrokes("right right enter cmd-a");
    cx.simulate_input("cancelled");
    let grid = view.read_with(cx, |view, _| Entity::clone(&view.grid));
    grid.update(cx, |grid, _| {
        let turned = ["2", "1"].map(|id| [Some(id), Some("paid"), None, Some("20.00")]);
        let page = sequelizer_engine::result::Page::from_cells(0, 4, turned.into_iter().flatten())
            .unwrap();
        grid.hold_page(page);
    });
    cx.simulate_keystrokes("enter");
    grid.read_with(cx, |grid, _| {
        let value = |key| grid.edits().value(&[key], "status").flatten();
        assert_eq!((value("1"), value("2")), (Some("cancelled"), None));
    });
}

/// ⌘S shows the statements; Commit asks the shell to run them, on
/// production only once the connection's name is typed; Back keeps the
/// edits.
#[gpui::test]
fn edits_are_reviewed_and_committed_on_production_only_when_named(cx: &mut TestAppContext) {
    let (view, events, cx) = editing(cx, Some("prod-orders"));
    cx.simulate_keystrokes("right right enter cmd-a");
    cx.simulate_input("cancelled");
    cx.simulate_keystrokes("enter cmd-s");
    assert!(view.read_with(cx, |v, _| v.review.is_some()));

    // Not named yet: nothing is asked of the shell.
    click("review-commit", cx);
    assert_eq!(events.read_with(cx, |e, _| e.clone()), []);
    click("review-confirm", cx);
    cx.simulate_input("prod-order");
    click("review-commit", cx);
    assert_eq!(events.read_with(cx, |e, _| e.clone()), []);
    click("review-confirm", cx);
    cx.simulate_input("s");
    click("review-commit", cx);
    assert_eq!(events.read_with(cx, |e, _| e.clone()), [TableEvent::Commit]);

    click("review-back", cx);
    assert!(view.read_with(cx, |v, _| v.review.is_none()));
    assert_eq!(
        view.read_with(cx, |v, cx| v.grid.read(cx).edits().counts().edits()),
        1
    );
}

/// The connection lost before the server answered says neither yes nor no:
/// the changes stay, and committing them again takes a look first.
#[gpui::test]
fn a_commit_nobody_answered_is_not_called_undone(cx: &mut TestAppContext) {
    let (view, events, cx) = editing(cx, None);
    cx.simulate_keystrokes("right right enter cmd-a");
    cx.simulate_input("cancelled");
    cx.simulate_keystrokes("enter");
    view.update_in(cx, TableView::open_review);
    cx.run_until_parked();
    let gone = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
    let lost = crate::db::Error::MySql(sequelizer_mysql::Error::Network(gone.into()));
    view.update_in(cx, |v, window, cx| v.answer_commit(Err(lost), window, cx));
    cx.run_until_parked();
    click("review-commit", cx);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [],
        "not pressed twice"
    );
    click("review-next", cx);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::Filtered]
    );
    let edits = view.read_with(cx, |v, cx| v.grid.read(cx).edits().counts().edits());
    assert_eq!(edits, 1);
}

/// A click on a header selects its column; a right-click opens the menu
/// on the cell, which copies the selection as CSV or as one INSERT, and
/// makes cells NULL; Esc closes it.
#[gpui::test]
fn the_grid_menu_copies_as_and_edits(cx: &mut TestAppContext) {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};

    let (view, _, cx) = editing(cx, None);
    let grid = view.read_with(cx, |v, _| v.grid.clone());
    let centres = |row, column, cx: &mut VisualTestContext| {
        grid.read_with(cx, |g, _| g.centres(row, column)).unwrap()
    };
    let right_click = |at, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
        });
        cx.run_until_parked();
    };

    // The status header: both rows of that column.
    let (_, header) = centres(0, 1, cx);
    cx.simulate_click(header, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        grid.read_with(cx, |g, _| g.selected_span()),
        Some(((0, 1), (1, 1)))
    );

    // Right-click inside the selection keeps it.
    let (cell, _) = centres(1, 1, cx);
    right_click(cell, cx);
    assert!(grid.read_with(cx, |g, _| g.menu_is_open()));
    click("menu-csv", cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("status\npending\npaid\n")
    );
    assert!(!grid.read_with(cx, |g, _| g.menu_is_open()));

    // Outside it, the cell under the pointer is taken.
    let (cell, _) = centres(0, 0, cx);
    right_click(cell, cx);
    assert_eq!(
        grid.read_with(cx, |g, _| g.selected_span()),
        Some(((0, 0), (0, 0)))
    );
    cx.simulate_keystrokes("shift-space");
    right_click(cell, cx);
    click("menu-insert", cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(
            "INSERT INTO shop.orders (id, status, note, total) VALUES\n  ('1', 'pending', NULL, '10.00');\n"
        )
    );

    // The note may be NULL.
    let (cell, _) = centres(1, 2, cx);
    right_click(cell, cx);
    click("menu-null", cx);
    assert_eq!(
        view.read_with(cx, |v, cx| v
            .grid
            .read(cx)
            .edits()
            .value(&["2"], "note")
            .map(|v| v.is_none())),
        Some(true)
    );

    right_click(cell, cx);
    cx.simulate_keystrokes("escape");
    assert!(!grid.read_with(cx, |g, _| g.menu_is_open()));
}

/// Copy as, with nothing selected, copies every row read; "+ Row" asks
/// for what has no default and adds the row to the pending edits.
#[gpui::test]
fn copy_as_and_new_rows_from_the_data_bar(cx: &mut TestAppContext) {
    let (view, _, cx) = editing(cx, None);
    click("rows-more", cx);
    click("copy-as-markdown", cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(
            "| id | status | note | total |\n| --- | --- | --- | --- |\n\
             | 1 | pending | NULL | 10.00 |\n| 2 | paid | hi | 20.00 |\n"
        )
    );

    click("rows-more", cx);
    click("add-row-open", cx);
    cx.simulate_input("3");
    click("add-row-add", cx);
    assert!(
        view.read_with(cx, |v, _| v.add_row.is_some()),
        "status is needed"
    );
    click("add-row-1", cx);
    cx.simulate_input("new");
    click("add-row-add", cx);
    assert!(view.read_with(cx, |v, _| v.add_row.is_none()));
    let counts = view.read_with(cx, |v, cx| v.grid.read(cx).edits().counts());
    assert_eq!((counts.inserted, counts.edits()), (1, 1));
    let pending: Vec<_> = view.read_with(cx, |v, cx| {
        v.grid.read(cx).edits().iter().cloned().collect()
    });
    assert_eq!(
        pending,
        [sequelizer_engine::edit::Pending::Insert {
            values: vec![
                ("id".into(), Some("3".into())),
                ("status".into(), Some("new".into())),
                ("note".into(), None),
            ]
        }]
    );
}

/// Export asks for a reason when a column is marked personal, then for a
/// file, and asks the shell to write it; the format picked names it.
#[gpui::test]
fn export_asks_why_for_personal_columns_then_for_a_file(cx: &mut TestAppContext) {
    let (view, events, cx) = editing_with(cx, None, Some("What the customer wrote [pii]"));
    click("rows-more", cx);
    click("export-open", cx);
    click("export-jsonl", cx);
    click("export-go", cx);
    assert!(!cx.did_prompt_for_new_path(), "no reason given yet");
    click("export-reason", cx);
    cx.simulate_input("ticket 4411");
    click("export-go", cx);
    assert!(cx.did_prompt_for_new_path());
    let chosen = std::path::PathBuf::from("/nowhere/orders.jsonl");
    cx.simulate_new_path_selection(|folder| {
        assert!(folder.is_absolute());
        Some(chosen.clone())
    });
    cx.run_until_parked();
    assert_eq!(events.read_with(cx, |e, _| e.clone()), [TableEvent::Export]);
    assert!(view.read_with(cx, |v, _| v.export.is_some()));
    click("export-close", cx);
    assert!(view.read_with(cx, |v, _| v.export.is_none()));
}

/// On a real server: Export reads the table by key, a part at a time,
/// through its filters, and writes every row whole to the file chosen.
#[cfg(feature = "server-tests")]
#[gpui::test]
fn an_export_writes_every_row_whole_to_the_file(cx: &mut TestAppContext) {
    use crate::db::server_tests::{target, wait};
    use crate::db::{Connection, Credentials, Password};
    use crate::io::Io;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let connection = wait(Connection::open(
        &io,
        target(),
        Credentials::password(Password::Given("sqz".into())),
    ))
    .unwrap();
    wait(connection.run(
        "DROP TABLE IF EXISTS sqz_app_export; \
         CREATE TABLE sqz_app_export (id int PRIMARY KEY, body text); \
         INSERT INTO sqz_app_export \
           SELECT g, CASE WHEN g = 7 THEN repeat('é', 6000) ELSE 'row ' || g END \
           FROM generate_series(1, 4500) g",
        1,
    ))
    .unwrap();
    let read = wait(connection.table("public", "sqz_app_export"))
        .unwrap()
        .unwrap();
    let source = read.source().unwrap();
    let (view, events, cx) = bench_with(cx, read, None);
    view.update(cx, |view, cx| {
        view.grid
            .update(cx, |grid, cx| grid.browse(&connection, source, 4_500, cx));
    });
    let started = std::time::Instant::now();
    while view.read_with(cx, |v, cx| !v.grid.read(cx).is_table()) {
        assert!(started.elapsed().as_secs() < 10, "rows never came");
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Stopped, it leaves the file that was there as it was.
    let path = std::env::temp_dir().join(format!("sqz-export-{}.csv", std::process::id()));
    std::fs::write(&path, "last month's").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.open_export(window, cx);
        view.file_chosen(Some(path.clone()), cx);
        view.start_export(&connection, window, cx);
    });
    cx.run_until_parked();
    click("export-stop", cx);
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "last month's");
    events.update(cx, |events, _| events.clear());

    view.update_in(cx, |view, window, cx| {
        view.open_export(window, cx);
        view.file_chosen(Some(path.clone()), cx);
    });
    assert_eq!(events.read_with(cx, |e, _| e.clone()), [TableEvent::Export]);
    view.update_in(cx, |view, window, cx| {
        view.start_export(&connection, window, cx);
    });
    let started = std::time::Instant::now();
    while view.read_with(cx, |v, _| {
        v.export
            .as_ref()
            .is_some_and(|d| !matches!(d.step, super::export::Step::Done { .. }))
    }) {
        assert!(
            started.elapsed().as_secs() < 20,
            "the export never finished"
        );
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines.len(), 4_501);
    assert_eq!(lines.first(), Some(&"id,body"));
    assert_eq!(lines.get(7).map(|l| l.len()), Some(2 + 12_000));
    assert_eq!(lines.last(), Some(&"4500,row 4500"));
    // Nothing personal here: nothing for the audit log.
    assert_eq!(events.read_with(cx, |e, _| e.len()), 1);
    wait(connection.run("DROP TABLE sqz_app_export", 1)).unwrap();
}

/// The Import dialog the page has open.
fn import_of<'a>(view: &TableView, cx: &'a gpui::App) -> Option<&'a super::import::Import> {
    view.import.as_ref().map(|(dialog, _)| dialog.read(cx))
}

/// A file to import is read and its columns matched to the table's;
/// Check asks the shell to run it; a file that can't be read says why.
#[gpui::test]
fn an_import_maps_the_files_columns_then_asks_to_check(cx: &mut TestAppContext) {
    let (view, events, cx) = editing(cx, None);
    let path = std::env::temp_dir().join(format!("sqz-import-{}.csv", std::process::id()));
    std::fs::write(&path, "id,Status,extra\n7,new,x\n8,,y\n").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.read_import(path.clone(), window, cx);
    });
    cx.run_until_parked();
    std::fs::remove_file(&path).unwrap();
    // id and Status match the table's id and status (letter case
    // aside); extra goes nowhere.
    let targets = view.read_with(cx, |v, cx| import_of(v, cx).map(super::import::targets));
    assert_eq!(targets, Some(vec![Some(0), Some(1), None]));
    click("import-check", cx);
    let asked = events.read_with(cx, |e, _| e.clone());
    assert!(matches!(&asked[..], [TableEvent::Import(_)]), "{asked:?}");
    click("import-cancel", cx);
    assert!(view.read_with(cx, |v, _| v.import.is_none()));

    let bad = std::env::temp_dir().join(format!("sqz-import-bad-{}.csv", std::process::id()));
    std::fs::write(&bad, b"a,\xff\n").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.read_import(bad.clone(), window, cx);
    });
    cx.run_until_parked();
    std::fs::remove_file(&bad).unwrap();
    let failed = view.read_with(cx, |v, cx| {
        import_of(v, cx).and_then(super::import::failure)
    });
    assert!(
        failed.as_deref().is_some_and(|f| f.contains("isn't UTF-8")),
        "{failed:?}"
    );
}

/// On a real server: Check finds the bad record and changes nothing;
/// Import adds the good ones; the grid is read again.
#[cfg(feature = "server-tests")]
#[gpui::test]
fn an_import_checks_then_adds_the_good_rows(cx: &mut TestAppContext) {
    use crate::db::server_tests::{target, wait};
    use crate::db::{Connection, Credentials, Password};
    use crate::io::Io;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let connection = wait(Connection::open(
        &io,
        target(),
        Credentials::password(Password::Given("sqz".into())),
    ))
    .unwrap();
    wait(connection.run(
        "DROP TABLE IF EXISTS sqz_app_import; \
         CREATE TABLE sqz_app_import (code text PRIMARY KEY, n int CHECK (n > 0)); \
         INSERT INTO sqz_app_import VALUES ('A', 1)",
        1,
    ))
    .unwrap();
    let read = wait(connection.table("public", "sqz_app_import"))
        .unwrap()
        .unwrap();
    let source = read.source().unwrap();
    let (view, events, cx) = bench_with(cx, read, None);
    view.update(cx, |view, cx| {
        view.grid
            .update(cx, |grid, cx| grid.browse(&connection, source, 1, cx));
    });
    let until = |cx: &mut VisualTestContext, done: &dyn Fn(&TableView, &gpui::App) -> bool| {
        let started = std::time::Instant::now();
        while !view.read_with(cx, |v, cx| done(v, cx)) {
            let state = view.read_with(cx, |v, cx| import_of(v, cx).map(super::import::state));
            assert!(started.elapsed().as_secs() < 10, "timed out: {state:?}");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    until(cx, &|v, cx| v.grid.read(cx).is_table());

    let path = std::env::temp_dir().join(format!("sqz-app-import-{}.csv", std::process::id()));
    std::fs::write(&path, "code,n\nA,5\nB,2\nC,-1\n").unwrap();
    view.update_in(cx, |view, window, cx| {
        view.read_import(path.clone(), window, cx);
    });
    // The connection reads the file again for each check and import.
    until(cx, &|v, cx| {
        import_of(v, cx).is_some_and(super::import::mapped)
    });
    let run = |cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            let (dialog, _) = view.import.as_ref().unwrap();
            dialog.update(cx, |dialog, cx| dialog.run(&connection, cx));
        });
    };
    click("import-check", cx);
    run(cx);
    until(cx, &|v, cx| {
        import_of(v, cx).is_some_and(super::import::reported)
    });
    let counts = view.read_with(cx, |v, cx| import_of(v, cx).and_then(super::import::counts));
    let said = view.read_with(cx, |v, cx| import_of(v, cx).map(super::import::said));
    assert_eq!(counts, Some((1, 1, 1)), "{said:?}");
    let rows = || {
        let sequelizer_engine::result::Outcome::Rows(open) =
            wait(connection.run("SELECT count(*) FROM sqz_app_import", 1)).unwrap()
        else {
            panic!("no count");
        };
        let count = match open.first.cell(0, 0) {
            Some(sequelizer_engine::result::Cell::Text { text, .. }) => text.to_owned(),
            other => panic!("{other:?}"),
        };
        wait(connection.close_rows()).unwrap();
        count
    };
    assert_eq!(rows(), "1", "a check writes nothing");

    click("import-go", cx);
    run(cx);
    until(cx, &|v, cx| {
        import_of(v, cx).is_some_and(super::import::reported)
    });
    assert_eq!(rows(), "2");
    click("import-close", cx);
    let asked = events.read_with(cx, |e, _| e.clone());
    assert!(
        matches!(
            &asked[..],
            [
                TableEvent::Import(_),
                TableEvent::Import(_),
                TableEvent::Filtered
            ]
        ),
        "{asked:?}"
    );
    wait(connection.run("DROP TABLE sqz_app_import", 1)).unwrap();
    std::fs::remove_file(&path).unwrap();
}

/// The rows have a scroll bar on the right whose thumb says how much of
/// them is in view; dragging it to the end of its track shows the last
/// rows, and a press on the track moves the view there.
#[gpui::test]
fn the_rows_scroll_bar_shows_where_the_view_is_and_drags(cx: &mut TestAppContext) {
    use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};
    use sequelizer_engine::result::{Page, ResultColumn};

    let (view, _, cx) = editing(cx, None);
    let grid = view.read_with(cx, |v, _| v.grid.clone());
    let values: Vec<String> = (1..=1000).map(|n| n.to_string()).collect();
    let page = Page::from_cells(0, 1, values.iter().map(|v| Some(v.as_str()))).unwrap();
    grid.update(cx, |grid, cx| {
        let n = ResultColumn {
            name: "n".into(),
            type_name: "int4".into(),
            numeric: true,
            from: None,
        };
        grid.hold(Box::new([n]), page, None, cx);
    });
    cx.run_until_parked();
    let (track, thumb) = grid.read_with(cx, |g, _| g.down_bar()).unwrap();
    // A thousand rows in a window of a few dozen: a short thumb, at the top.
    assert!(
        thumb.size.height < track.size.height / 10.,
        "{thumb:?} in {track:?}"
    );
    assert_eq!(thumb.origin.y, track.origin.y);

    let press = |at, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
    };
    let release = |at, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
        });
        cx.run_until_parked();
    };
    let bottom = point(
        thumb.center().x,
        track.origin.y + track.size.height + px(40.),
    );
    press(thumb.center(), cx);
    cx.simulate_event(MouseMoveEvent {
        position: bottom,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    release(bottom, cx);
    let (_, moved) = grid.read_with(cx, |g, _| g.down_bar()).unwrap();
    let gap = (track.origin.y + track.size.height) - (moved.origin.y + moved.size.height);
    assert!(gap.abs() < px(0.5), "{moved:?} in {track:?}");
    let end = grid.read_with(cx, |g, _| g.scrolled()).unwrap();
    assert!(end > px(0.));
    // Nothing was selected by the drag.
    assert_eq!(grid.read_with(cx, |g, _| g.selected_span()), None);

    // A press near the track's top: the view goes back there.
    let near_top = point(thumb.center().x, track.origin.y + px(2.));
    press(near_top, cx);
    release(near_top, cx);
    let back = grid.read_with(cx, |g, _| g.scrolled()).unwrap();
    assert!(back < end / 10., "{back:?} of {end:?}");
}

#[gpui::test]
fn profile_asks_for_the_statistics_once_and_draws_them_when_they_come(cx: &mut TestAppContext) {
    use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};

    use super::Profiled;

    let (view, events, cx) = bench(cx);
    click("sub-More", cx);
    click("sub-Profile", cx);
    assert_eq!(view.read_with(cx, |view, _| view.shown), Sub::Profile);
    assert_eq!(
        events.read_with(cx, |e, _| e.clone()),
        [TableEvent::ReadProfile]
    );
    let status = ColumnProfile {
        name: "status".into(),
        type_name: "text".into(),
        null_fraction: 0.,
        distinct: Some(sequelizer_engine::Distinct::Count(3.)),
        width: 7,
        common: vec![("shipped".into(), 0.6), ("paid".into(), 0.3)],
        spread: Spread::None,
    };
    view.update(cx, |view, cx| {
        view.profile = Profiled::Ready(Box::new(Profile {
            columns: vec![status],
        }));
        cx.notify();
    });
    cx.run_until_parked();
    // Away and back: read already, so not asked again.
    click("sub-Structure", cx);
    click("sub-More", cx);
    click("sub-Profile", cx);
    assert_eq!(events.read_with(cx, |e, _| e.len()), 1);
}

/// On a real server: a table opens on its structure, and its rows are
/// read only once Data is shown.
#[cfg(feature = "server-tests")]
#[gpui::test]
fn a_table_reads_no_rows_until_data_is_shown(cx: &mut TestAppContext) {
    use crate::db::server_tests::{target, wait};
    use crate::db::{Connection, Credentials, Password};
    use crate::io::Io;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let connection = wait(Connection::open(
        &io,
        target(),
        Credentials::password(Password::Given("sqz".into())),
    ))
    .unwrap();
    wait(connection.run(
        "DROP TABLE IF EXISTS sqz_app_lazy; \
         CREATE TABLE sqz_app_lazy (id int PRIMARY KEY, body text); \
         INSERT INTO sqz_app_lazy SELECT g, 'row ' || g FROM generate_series(1, 300) g",
        1,
    ))
    .unwrap();
    let read = wait(connection.table("public", "sqz_app_lazy"))
        .unwrap()
        .unwrap();
    let (view, _, cx) = bench_with(cx, read, None);
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.grid.read(cx).is_table());
    view.update(cx, |view, cx| {
        view.shown = Sub::Structure;
        view.schema = "public".into();
        view.name = "sqz_app_lazy".into();
        view.load(&connection, cx);
    });
    let started = std::time::Instant::now();
    assert!(view.read_with(cx, |v, _| v.reading()));
    while view.read_with(cx, |v, _| v.reading()) {
        // Read again under what is shown: the page is never blank meanwhile.
        assert!(view.read_with(cx, |v, _| v.table().is_some()));
        assert!(started.elapsed().as_secs() < 10, "the table never came");
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // The structure is here; no row has been asked for.
    cx.run_until_parked();
    assert!(!rows(cx));
    assert!(view.read_with(cx, |v, _| v.waiting.is_some()));

    view.update(cx, |view, cx| view.show(Sub::Data, cx));
    let started = std::time::Instant::now();
    while !rows(cx) {
        assert!(started.elapsed().as_secs() < 10, "rows never came");
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(view.read_with(cx, |v, _| v.waiting.is_none()));
    wait(connection.run("DROP TABLE sqz_app_lazy", 1)).unwrap();
}

/// A narrow window (the assistant open beside the table) doesn't cut the
/// structure's last columns off: the list scrolls sideways to them.
#[gpui::test]
fn a_narrow_structure_scrolls_sideways(cx: &mut TestAppContext) {
    let (view, _, cx) = bench(cx);
    view.update(cx, |view, cx| {
        view.shown = Sub::Structure;
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(700.), gpui::px(700.)));
    cx.run_until_parked();
    let comment = |cx: &mut VisualTestContext| {
        cx.debug_bounds("col-means")
            .unwrap_or_else(|| panic!("the last column isn't drawn"))
    };
    let before = comment(cx);
    let window = cx.debug_bounds("col-column").unwrap();
    // Past the window's right edge: cut off until scrolled to.
    assert!(before.right() > gpui::px(700.), "{before:?}");
    cx.simulate_event(gpui::ScrollEvent {
        position: window.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(-600.), gpui::px(0.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.run_until_parked();
    let after = comment(cx);
    assert!(after.left() < before.left(), "{before:?} → {after:?}");
    assert!(after.right() <= gpui::px(700.), "{after:?}");
}

#[gpui::test]
fn a_neighbour_lights_its_line_and_opens_when_pressed(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(cx);
    click("sub-Relations", cx);
    let shipments = cx
        .debug_bounds("relation-shipments")
        .expect("on the map")
        .center();
    cx.simulate_mouse_move(shipments, None, Modifiers::none());
    assert_eq!(
        view.read_with(cx, |view, _| view.over),
        Some(relations::Over::PointsHere(1))
    );
    click("relation-shipments", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::Open {
            schema: "shop".into(),
            name: "shipments".into(),
        }]
    );
}
