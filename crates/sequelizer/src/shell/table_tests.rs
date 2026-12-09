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
        columns: vec![column("id", "bigint"), column("status", "text")],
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
            collations: vec![None, None],
            ..Default::default()
        },
        key: None,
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
