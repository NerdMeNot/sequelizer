//! The table view driven as a person would, in GPUI's test window:
//! sub-tabs clicked, the DDL's options toggled, copied and opened, the
//! lists under it switched, an unused index's DROP drafted.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, prelude::*};
use sequelizer_engine::{About, ColumnDetail, Dependency, Index, IndexKind, Shape, TableDetails};

use super::{Opened, Read, Sub, TableEvent, TableView, Uses};
use crate::db::TableRead;
use crate::grid::ResultGrid;
use crate::theme::Appearance;

fn column(name: &str, type_name: &str) -> ColumnDetail {
    ColumnDetail {
        name: name.into(),
        type_name: type_name.into(),
        nullable: false,
        default: None,
        comment: None,
        null_fraction: None,
        distinct: None,
        readable: true,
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

/// `shop.orders` as the catalog might describe it: two columns, a key,
/// one index in use and one never scanned.
fn orders() -> TableRead {
    orders_with(vec![column("id", "bigint"), column("status", "text")], None)
}

/// The orders table with these columns and key.
fn orders_with(
    columns: Vec<ColumnDetail>,
    key: Option<sequelizer_pg::keyset::RowKey>,
) -> TableRead {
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
        pointed_from: Vec::new(),
        triggers: Vec::new(),
        row_security: false,
        policies: Vec::new(),
        grants: Vec::new(),
        depends_on: vec![dependency(
            "table",
            "shop.customers",
            "constraint orders_customer_fk",
        )],
        used_by: vec![dependency("view", "shop.paid", "column status")],
    };
    let table = sequelizer_pg::table::Table {
        details,
        shapes: sequelizer_pg::table::Shapes {
            collations,
            ..Default::default()
        },
        key,
    };
    TableRead::made("shop", "orders", table)
}

/// The view in a window, its details read, with every event it emits.
fn bench(
    cx: &mut TestAppContext,
) -> (
    Entity<TableView>,
    Entity<Vec<TableEvent>>,
    &mut VisualTestContext,
) {
    cx.update(crate::editor::bind_keys);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let grid = cx.new(|cx| ResultGrid::new(cx));
        let mut view = TableView::new(
            Opened {
                schema: "shop",
                name: "orders",
                place: "dev · shop_db · shop".to_owned(),
                grid,
                index_last_used: true,
                source: crate::editor::Source::default(),
                appearance: Appearance::default(),
            },
            cx,
        );
        view.read = Read::Ready(Box::new(orders()));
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
    for (selector, sub) in [
        ("sub-Structure", Sub::Structure),
        ("sub-Indexes", Sub::Indexes),
        ("sub-Relations", Sub::Relations),
        ("sub-Grants", Sub::Grants),
        ("sub-Info & DDL", Sub::Ddl),
        ("sub-Data", Sub::Data),
    ] {
        click(selector, cx);
        assert_eq!(view.read_with(cx, |view, _| view.shown), sub, "{selector}");
    }
}

#[gpui::test]
fn the_ddl_follows_its_options_and_is_copied_and_opened_whole(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(cx);
    click("sub-Info & DDL", cx);
    let script = |cx: &VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.ddl
                .script
                .as_ref()
                .map(|script| script.text.clone())
                .unwrap_or_default()
        })
    };
    assert!(script(cx).contains("CREATE INDEX orders_status_idx"));

    click("ddl-Indexes", cx);
    assert!(!view.read_with(cx, |view, _| view.ddl.options.indexes));
    assert!(!script(cx).contains("CREATE INDEX"), "indexes left out");
    click("ddl-Indexes", cx);
    assert!(script(cx).contains("CREATE INDEX orders_status_idx"));

    click("ddl-IF NOT EXISTS", cx);
    assert!(script(cx).contains("CREATE TABLE IF NOT EXISTS shop.orders"));

    click("ddl-copy", cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied, Some(script(cx)));

    click("ddl-open", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [TableEvent::OpenSql(script(cx))]
    );
}

#[gpui::test]
fn what_the_table_uses_and_what_uses_it_show_under_the_ddl(cx: &mut TestAppContext) {
    let (view, _, cx) = bench(cx);
    click("sub-Info & DDL", cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.uses),
        Some(Uses::DependsOn)
    );
    click("uses-Used by", cx);
    assert_eq!(view.read_with(cx, |view, _| view.uses), Some(Uses::UsedBy));
    click("close-uses", cx);
    assert_eq!(view.read_with(cx, |view, _| view.uses), None);
}

#[gpui::test]
fn a_section_jumps_the_script_to_where_it_starts(cx: &mut TestAppContext) {
    let (view, _, cx) = bench(cx);
    click("sub-Info & DDL", cx);
    let indexes = view.read_with(cx, |view, _| {
        view.ddl.script.as_ref().and_then(|script| {
            script
                .sections
                .iter()
                .find(|(section, _, _)| *section == sequelizer_engine::DdlSection::Indexes)
                .map(|(_, lines, _)| lines.start)
        })
    });
    click("section-Indexes", cx);
    let cursor = view.read_with(cx, |view, cx| view.ddl.editor.read(cx).cursor());
    assert_eq!(
        Some(cursor.0),
        indexes.map(|line| line + 1),
        "on its first line"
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

#[test]
fn the_facts_read_as_the_board_writes_them() {
    let read = orders();
    let facts = super::facts(read.details(), 1_000_000);
    let fact = |label: &str| {
        facts
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(fact("TYPE"), Some("table · heap"));
    assert_eq!(fact("ROWS"), Some("~979 live"));
    assert_eq!(fact("DEAD ROWS"), Some("2 %"));
    assert_eq!(fact("TABLESPACE"), Some("pg_default"));
    assert_eq!(fact("LAST VACUUM"), Some("never"));
    assert_eq!(super::share(3, 1_000), "0.3 %");
    assert_eq!(super::share(1, 1_000_000), "0.1 %");
    assert_eq!(super::share(0, 10), "0 %");
    assert_eq!(super::share(21, 1_000), "2 %");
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
