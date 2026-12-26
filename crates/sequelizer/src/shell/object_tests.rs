//! What each kind's screen says and offers, worked out from details a
//! test makes up, and the screen driven as a person would in GPUI's test
//! window: its actions clicked, Refresh pressed.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, prelude::*};
use sequelizer_engine::{
    Calls, Dependency, Dialect, Exposure, Fires, FunctionDetails, Index, IndexDetails, IndexKind,
    MatviewDetails, ObjectDetails, ObjectKind, SearchPath, SequenceInfo, Similar, Trigger,
    TriggerDetails, TriggerState, TypeDetails, TypeShape, ViewColumn, ViewDetails, Volatility,
};

use super::{
    Asked, At, Does, Main, ObjectEvent, ObjectView, Opened, Read, Screen, Tone, screen, share, used,
};
use crate::db::ObjectRead;

fn dependency(kind: &str, name: &str) -> Dependency {
    Dependency {
        kind: kind.into(),
        name: name.into(),
        via: "".into(),
    }
}

const ASKED: Asked<'static> = Asked {
    dialect: Dialect::Postgres,
    schema: "shop",
    name: "paid_orders",
    has_rows: true,
    security_invoker: true,
};

fn column(name: &str, comment: Option<&str>) -> ViewColumn {
    ViewColumn {
        name: name.into(),
        type_name: "bigint".into(),
        comment: comment.map(Into::into),
    }
}

fn view(exposes: bool, runs_as_owner: Option<bool>) -> ObjectRead {
    ObjectRead::made(
        "shop",
        "paid_orders",
        ObjectDetails::View(ViewDetails {
            owner: "app_owner".into(),
            comment: None,
            definition: " SELECT id\n   FROM shop.orders;".into(),
            columns: vec![column("id", None)],
            reads: vec!["shop.orders".into()],
            used_by: vec![dependency("view", "shop.weekly")],
            runs_as_owner,
            exposes: if exposes {
                vec![Exposure {
                    role: "analyst".into(),
                    table: "shop.orders".into(),
                }]
            } else {
                Vec::new()
            },
        }),
    )
}

fn labels(screen: &Screen) -> Vec<&str> {
    screen.actions.iter().map(|a| a.label.as_str()).collect()
}

fn sql_of(screen: &Screen, label: &str) -> String {
    match screen
        .actions
        .iter()
        .find(|a| a.label == label)
        .map(|a| &a.does)
    {
        Some(Does::Sql(sql)) => sql.clone(),
        other => panic!("{label}: {other:?}"),
    }
}

fn fact<'a>(screen: &'a Screen, label: &str) -> (&'a str, Tone) {
    let fact = screen
        .facts
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("no fact {label}"));
    (&fact.value, fact.tone)
}

#[test]
fn a_view_that_exposes_a_table_says_so_and_drafts_the_fix_where_the_server_has_it() {
    let read = view(true, Some(true));
    let shown = screen(&read, &ASKED);
    assert_eq!(
        labels(&shown),
        ["Query it", "Open in Query", "Write the fix"]
    );
    assert_eq!(
        sql_of(&shown, "Query it"),
        "SELECT *\nFROM shop.paid_orders\nLIMIT 100"
    );
    assert_eq!(
        sql_of(&shown, "Open in Query"),
        "CREATE OR REPLACE VIEW shop.paid_orders AS\nSELECT id\n   FROM shop.orders;\n"
    );
    assert_eq!(
        sql_of(&shown, "Write the fix"),
        "ALTER VIEW shop.paid_orders SET (security_invoker = on);\n"
    );
    let (title, body) = shown.callout.as_ref().unwrap();
    assert_eq!(title, "Exposes shop.orders to roles that can’t read it");
    assert!(body.starts_with("analyst can SELECT paid_orders"), "{body}");
    assert_eq!(fact(&shown, "security_invoker").1, Tone::Warning);
    assert_eq!(fact(&shown, "Used by").0, "shop.weekly (view)");

    // PostgreSQL 14: no security_invoker to draft; the callout says what
    // to do instead.
    let fourteen = Asked {
        security_invoker: false,
        ..ASKED
    };
    let shown = screen(&view(true, None), &fourteen);
    assert_eq!(labels(&shown), ["Query it", "Open in Query"]);
    assert!(shown.callout.as_ref().unwrap().1.contains("PostgreSQL 15"));
    assert_eq!(
        fact(&shown, "Runs as").0,
        "its owner (PostgreSQL 14 has no other choice)"
    );

    // Nothing exposed: no callout, nothing to draft.
    let shown = screen(&view(false, Some(false)), &ASKED);
    assert!(shown.callout.is_none());
    assert_eq!(fact(&shown, "security_invoker").1, Tone::Good);
    assert_eq!(labels(&shown), ["Query it", "Open in Query"]);
}

fn matview(unique_index: Option<&str>, populated: bool) -> ObjectRead {
    ObjectRead::made(
        "shop",
        "daily",
        ObjectDetails::Materialized(MatviewDetails {
            owner: "app_owner".into(),
            comment: None,
            definition: " SELECT 1 AS one;".into(),
            columns: vec![column("one", None)],
            rows: Some(365),
            bytes: 16_384,
            populated,
            unique_index: unique_index.map(Into::into),
            reads: vec![("shop.orders".into(), 1 << 20)],
            used_by: Vec::new(),
        }),
    )
}

#[test]
fn a_materialized_view_refreshes_concurrently_only_when_it_can() {
    let asked = Asked {
        name: "daily",
        ..ASKED
    };
    let shown = screen(&matview(Some("daily_day"), true), &asked);
    assert_eq!(
        labels(&shown),
        ["Write a concurrent refresh", "Query it", "Open in Query"]
    );
    assert_eq!(
        sql_of(&shown, "Write a concurrent refresh"),
        "REFRESH MATERIALIZED VIEW CONCURRENTLY shop.daily;\n"
    );
    assert_eq!(fact(&shown, "Refresh").1, Tone::Good);
    assert_eq!(fact(&shown, "Refresh cost").0, "Reads shop.orders (1.0 MB)");
    assert_eq!(
        sql_of(&shown, "Open in Query"),
        "CREATE MATERIALIZED VIEW shop.daily AS\nSELECT 1 AS one;\n"
    );
    assert_eq!(shown.actions[0].at, At::Head);
    assert!(shown.callout.is_none());

    // No unique index: the plain refresh, and a warning about it.
    let shown = screen(&matview(None, true), &asked);
    assert_eq!(
        sql_of(&shown, "Write a refresh"),
        "REFRESH MATERIALIZED VIEW shop.daily;\n"
    );
    assert_eq!(fact(&shown, "Refresh").1, Tone::Warning);

    // Never populated: CONCURRENTLY would fail, so even with the index
    // the first refresh is plain.
    let shown = screen(&matview(Some("daily_day"), false), &asked);
    assert_eq!(labels(&shown)[0], "Write a refresh");
    assert_eq!(shown.callout.as_ref().unwrap().0, "Holds no rows yet");
    assert_eq!(shown.actions[0].at, At::Note);
}

fn function(security_definer: bool, search_path: Option<&str>, source: Option<&str>) -> ObjectRead {
    ObjectRead::made(
        "shop",
        "refund(order_id bigint)",
        ObjectDetails::Function(FunctionDetails {
            signature: "refund(order_id bigint)".into(),
            kind: "function".into(),
            language: "plpgsql".into(),
            volatility: Volatility::Volatile,
            security_definer,
            returns: Some("void".into()),
            owner: "postgres".into(),
            owner_superuser: true,
            comment: None,
            source: source.map(Into::into),
            public_execute: true,
            executable_by: Some(Vec::new()),
            search_path: search_path
                .map_or(SearchPath::Callers, |path| SearchPath::Fixed(path.into())),
            calls: Calls::Counted {
                calls: 1_204,
                total_ms: 2_500.0,
            },
        }),
    )
}

#[test]
fn a_functions_ways_are_said_in_its_engines_words() {
    let read = function(true, None, None);
    let ObjectDetails::Function(details) = read.details() else {
        panic!("a function")
    };
    assert_eq!(
        super::function_subtitle(details, Dialect::MySql),
        "plpgsql · NOT DETERMINISTIC · SQL SECURITY DEFINER · returns void"
    );
    assert_eq!(
        super::function_subtitle(details, Dialect::Postgres),
        "plpgsql · VOLATILE · SECURITY DEFINER · returns void"
    );
}

#[test]
fn a_security_definer_function_without_a_search_path_gets_the_fix_drafted() {
    let source = "CREATE OR REPLACE FUNCTION shop.refund(order_id bigint)\n...";
    let shown = screen(&function(true, None, Some(source)), &ASKED);
    assert_eq!(shown.title, "refund(order_id bigint)");
    assert_eq!(
        shown.subtitle,
        "plpgsql · VOLATILE · SECURITY DEFINER · returns void"
    );
    assert_eq!(labels(&shown), ["Write the fix", "Open in Query"]);
    assert_eq!(
        sql_of(&shown, "Write the fix"),
        "ALTER FUNCTION shop.refund(order_id bigint) SET search_path = pg_catalog, shop;\n\
         REVOKE EXECUTE ON FUNCTION shop.refund(order_id bigint) FROM PUBLIC;\n"
    );
    assert_eq!(sql_of(&shown, "Open in Query"), source);
    let (title, _) = shown.callout.as_ref().unwrap();
    assert_eq!(
        title,
        "Runs as a superuser, callable by anyone, no fixed search_path"
    );
    assert_eq!(fact(&shown, "Owner").0, "postgres (superuser)");
    assert_eq!(fact(&shown, "Executable by").1, Tone::Warning);
    assert_eq!(fact(&shown, "search_path").1, Tone::Warning);
    assert_eq!(fact(&shown, "Calls").0, "1,204 calls · 2,500 ms in all");

    // With its search path fixed there is nothing to warn about.
    let shown = screen(
        &function(true, Some("pg_catalog, shop"), Some(source)),
        &ASKED,
    );
    assert!(shown.callout.is_none());
    assert_eq!(labels(&shown), ["Open in Query"]);
}

#[test]
fn a_trigger_says_what_it_does_and_leads_to_its_table() {
    let read = |state| {
        ObjectRead::made(
            "shop",
            "touch on orders",
            ObjectDetails::Trigger(TriggerDetails {
                trigger: Trigger {
                    name: "touch".into(),
                    when: "BEFORE UPDATE, each row".into(),
                    fires: Fires::default(),
                    calls: "shop.touch()".into(),
                    state,
                    statement: "CREATE TRIGGER touch BEFORE UPDATE ON shop.orders".into(),
                },
                on: "orders".into(),
                on_kind: ObjectKind::Table,
                comment: None,
                runs: Some("CREATE OR REPLACE FUNCTION shop.touch()\n".into()),
            }),
        )
    };
    let asked = Asked {
        name: "touch on orders",
        ..ASKED
    };
    let shown = screen(&read(TriggerState::Enabled), &asked);
    assert_eq!(shown.title, "touch on orders");
    assert_eq!(labels(&shown), ["Open orders", "Open in Query"]);
    assert_eq!(
        sql_of(&shown, "Open in Query"),
        "CREATE OR REPLACE TRIGGER touch BEFORE UPDATE ON shop.orders;\n\n\
         CREATE OR REPLACE FUNCTION shop.touch();\n"
    );
    assert_eq!(fact(&shown, "On").0, "shop.orders");
    // One that is off stays off when it is put back, and says so.
    let shown = screen(&read(TriggerState::Disabled), &asked);
    assert_eq!(fact(&shown, "State").1, Tone::Warning);
    assert!(sql_of(&shown, "Open in Query").contains("DISABLE TRIGGER"));
}

#[test]
fn an_index_says_how_much_it_is_read_and_an_unfinished_one_its_fix() {
    let read = |valid, scans| {
        ObjectRead::made(
            "shop",
            "orders_by_day",
            ObjectDetails::Index(IndexDetails {
                index: Index {
                    name: "orders_by_day".into(),
                    definition: "btree (placed_at)".into(),
                    statement: "CREATE INDEX orders_by_day ON shop.orders".into(),
                    kind: IndexKind::Plain,
                    constraint: false,
                    valid,
                    bytes: 8192,
                    scans,
                    last_used: None,
                },
                on: "orders".into(),
                on_kind: ObjectKind::Table,
                comment: None,
            }),
        )
    };
    let shown = screen(&read(true, Some(0)), &ASKED);
    assert_eq!(shown.subtitle, "On orders, btree (placed_at)");
    assert_eq!(fact(&shown, "Read").0, "never, since statistics began");
    assert_eq!(labels(&shown), ["Open orders", "Open in Query"]);
    assert!(shown.callout.is_none());
    let shown = screen(&read(false, None), &ASKED);
    assert!(shown.callout.is_some());
    assert_eq!(
        sql_of(&shown, "Write the fix"),
        "REINDEX INDEX CONCURRENTLY shop.orders_by_day;"
    );
    // Nothing counts them here: nothing is said of it.
    assert!(shown.facts.iter().all(|fact| fact.label != "Read"));
}

#[test]
fn an_aggregate_has_no_source_to_edit() {
    let shown = screen(&function(false, None, None), &ASKED);
    assert_eq!(labels(&shown), [""; 0]);
    assert!(matches!(shown.main, Main::Words(_)));
    assert!(shown.callout.is_none());
}

fn sequence(
    name: &str,
    column: Option<&str>,
    type_name: &str,
    last: Option<i64>,
    limit: i64,
) -> SequenceInfo {
    SequenceInfo {
        name: name.into(),
        column: column.map(Into::into),
        identity: false,
        type_name: type_name.into(),
        last_value: last,
        limit,
        increment: 1,
    }
}

#[test]
fn shares_read_as_people_read_them() {
    assert_eq!(share(0), "0 %");
    assert_eq!(share(1), "< 0.01 %");
    assert_eq!(share(2_500_000), "0.25 %");
    assert_eq!(share(689_600_000), "69 %");
    assert_eq!(share(1_000_000_000), "100 %");
    let int = i64::from(i32::MAX);
    assert_eq!(used(&sequence("s", None, "integer", None, int)), None);
    assert_eq!(
        used(&sequence("s", None, "integer", Some(int), int)),
        Some(1_000_000_000)
    );
    // A sequence counting down from -1 has used none of its upward room.
    assert_eq!(
        used(&sequence("s", None, "integer", Some(-5), int)),
        Some(0)
    );
    // The largest bigint doesn't overflow the sum.
    assert_eq!(
        used(&sequence("s", None, "bigint", Some(i64::MAX), i64::MAX)),
        Some(1_000_000_000)
    );
    assert_eq!(used(&sequence("s", None, "integer", Some(5), 0)), None);
}

#[test]
fn sequences_are_ranked_by_headroom_and_the_closest_one_gets_a_plan() {
    let int = i64::from(i32::MAX);
    let read = ObjectRead::made(
        "shop",
        "ticket_seq",
        ObjectDetails::Sequences(vec![
            sequence("ticket_seq", None, "bigint", Some(10), i64::MAX),
            sequence(
                "events_id_seq",
                Some("events.id"),
                "integer",
                Some(1_481_000_000),
                int,
            ),
            sequence("unused_seq", None, "integer", None, int),
        ]),
    );
    let asked = Asked {
        name: "ticket_seq",
        ..ASKED
    };
    let shown = screen(&read, &asked);
    assert_eq!(shown.title, "3 sequences");
    let Main::Rows(rows) = &shown.main else {
        panic!("not a table");
    };
    let first: Vec<&str> = rows.cells.iter().map(|r| r[0].text.as_str()).collect();
    assert_eq!(
        first,
        [
            "events.id (integer)",
            "ticket_seq (bigint)",
            "unused_seq (integer)"
        ]
    );
    assert_eq!(rows.cells[0][1].text, "1,481,000,000");
    assert_eq!(rows.cells[0][2].text, "69 % used");
    assert_eq!(rows.cells[0][2].tone, Tone::Warning);
    assert_eq!(rows.cells[2][2].text, "not used yet");
    // The one opened is marked; the ranking still leads with the closest.
    let picked: Vec<Tone> = rows.cells.iter().map(|r| r[0].tone).collect();
    assert_eq!(picked, [Tone::Plain, Tone::Picked, Tone::Plain]);
    assert_eq!(fact(&shown, "Left").0, "666,483,647 values");
    assert_eq!(
        shown.callout.as_ref().unwrap().0,
        "Plan the bigint change while it’s cheap to schedule"
    );
    assert_eq!(
        sql_of(&shown, "Write the change to bigint"),
        "-- Rewrites shop.events, holding a lock that blocks reads and writes until it ends.\n\
         ALTER TABLE shop.events ALTER COLUMN id TYPE bigint;\n\
         ALTER SEQUENCE shop.events_id_seq AS bigint;\n"
    );

    // All bigint and far from the limit: nothing to plan.
    let read = ObjectRead::made(
        "shop",
        "ticket_seq",
        ObjectDetails::Sequences(vec![sequence(
            "ticket_seq",
            Some("tickets.id"),
            "bigint",
            Some(10),
            i64::MAX,
        )]),
    );
    let shown = screen(&read, &ASKED);
    assert!(shown.callout.is_none());
    assert_eq!(labels(&shown), [""; 0]);
}

fn status_type(used_by: Vec<Dependency>, similar: Vec<Similar>) -> ObjectRead {
    ObjectRead::made(
        "shop",
        "order_status",
        ObjectDetails::Type(TypeDetails {
            owner: "app_owner".into(),
            comment: None,
            shape: TypeShape::Enum(vec!["new".into(), "paid".into(), "shipped".into()]),
            used_by,
            similar,
        }),
    )
}

#[test]
fn an_enum_nothing_uses_points_at_the_column_that_holds_its_values() {
    let asked = Asked {
        name: "order_status",
        has_rows: false,
        ..ASKED
    };
    let similar = Similar {
        column: "orders.status".into(),
        type_name: "text".into(),
        shared: 3,
        extra: vec!["canceled".into()],
    };
    let shown = screen(&status_type(Vec::new(), vec![similar]), &asked);
    assert_eq!(shown.subtitle, "enum · 3 values · used by 0 columns");
    assert_eq!(labels(&shown), ["See orders.status", "Write the DROP"]);
    assert_eq!(
        shown.actions[0].does,
        Does::Open {
            schema: "shop".into(),
            name: "orders".into(),
            kind: ObjectKind::Table,
        }
    );
    assert_eq!(
        sql_of(&shown, "Write the DROP"),
        "DROP TYPE shop.order_status;\n"
    );
    assert_eq!(shown.callout.as_ref().unwrap().0, "Made, then never used");
    assert_eq!(
        fact(&shown, "Similar data").0,
        "orders.status (text) holds 3 of its values plus “canceled”"
    );
    assert_eq!(fact(&shown, "Used by").1, Tone::Warning);

    // In use: nothing to drop, nothing to warn about.
    let shown = screen(
        &status_type(vec![dependency("column", "orders.status")], Vec::new()),
        &asked,
    );
    assert_eq!(labels(&shown), [""; 0]);
    assert!(shown.callout.is_none());
    assert_eq!(shown.subtitle, "enum · 3 values · used by 1 column");
}

#[test]
fn a_domain_lists_its_base_and_its_rules() {
    let read = ObjectRead::made(
        "shop",
        "cents",
        ObjectDetails::Type(TypeDetails {
            owner: "app_owner".into(),
            comment: None,
            shape: TypeShape::Domain {
                base: "bigint".into(),
                not_null: true,
                default: Some("0".into()),
                checks: vec!["CHECK ((VALUE >= 0))".into()],
            },
            used_by: vec![dependency("column", "orders.total")],
            similar: Vec::new(),
        }),
    );
    let shown = screen(&read, &ASKED);
    assert_eq!(shown.subtitle, "domain over bigint");
    let Main::Rows(rows) = &shown.main else {
        panic!("not a table");
    };
    let text: Vec<(&str, &str)> = rows
        .cells
        .iter()
        .map(|r| (r[0].text.as_str(), r[1].text.as_str()))
        .collect();
    assert_eq!(
        text,
        [
            ("over", "bigint"),
            ("null", "NOT NULL"),
            ("default", "0"),
            ("check", "CHECK ((VALUE >= 0))")
        ]
    );
    // Only an unused enum earns the callout.
    assert!(shown.callout.is_none());
}

// ---- Driven in a window ----

/// The screen in a window, its details read, with every event it emits.
fn bench(
    read: ObjectRead,
    kind: ObjectKind,
    cx: &mut TestAppContext,
) -> (
    Entity<ObjectView>,
    Entity<Vec<ObjectEvent>>,
    &mut VisualTestContext,
) {
    cx.update(crate::editor::bind_keys);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let grid = cx.new(|cx| crate::grid::ResultGrid::new(cx));
        let mut view = ObjectView::new(
            Opened {
                schema: "shop",
                name: "paid_orders",
                kind,
                grid: kind.has_rows().then_some(grid),
                security_invoker: true,
                source: crate::editor::Source::default(),
            },
            cx,
        );
        view.ready(Read::Ready(Box::new(read)), cx);
        view
    });
    let events = cx.new(|_| Vec::new());
    cx.update(|_, cx| {
        // The handle the subscription keeps, to note each event.
        let noted = events.clone();
        cx.subscribe(&view, move |_, event: &ObjectEvent, cx| {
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
fn a_views_actions_open_its_rows_and_its_drafts_in_sql_tabs(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(view(true, Some(true)), ObjectKind::View, cx);
    // The statement that makes it is in the editor.
    let text = view.read_with(cx, |view, cx| {
        view.editor.read(cx).slice(0..usize::MAX).to_owned()
    });
    assert_eq!(
        text,
        "CREATE OR REPLACE VIEW shop.paid_orders AS\nSELECT id\n   FROM shop.orders;\n"
    );
    click("action-0", cx);
    click("action-2", cx);
    click("refresh-object", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [
            ObjectEvent::OpenSql("SELECT *\nFROM shop.paid_orders\nLIMIT 100".to_owned()),
            ObjectEvent::OpenSql(
                "ALTER VIEW shop.paid_orders SET (security_invoker = on);\n".to_owned()
            ),
            ObjectEvent::Refresh,
        ]
    );
}

#[gpui::test]
fn a_views_rows_are_read_once_and_only_when_its_data_is_shown(cx: &mut TestAppContext) {
    let (_, events, cx) = bench(view(false, Some(false)), ObjectKind::View, cx);
    let so_far = |cx: &mut VisualTestContext| events.read_with(cx, |events, _| events.clone());
    assert_eq!(so_far(cx), []);
    click("sub-Data", cx);
    click("sub-DDL", cx);
    // Its DDL opens from its own tab.
    click("action-1", cx);
    click("sub-Data", cx);
    assert_eq!(
        so_far(cx),
        [
            ObjectEvent::Rows,
            ObjectEvent::OpenSql(
                "CREATE OR REPLACE VIEW shop.paid_orders AS\nSELECT id\n   FROM shop.orders;\n"
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn a_views_columns_say_what_they_mean_only_where_somebody_said_it() {
    let shown = |columns: &[ViewColumn]| match super::columns(columns) {
        Main::Rows(rows) => (rows.columns.len(), rows.cells[0].len()),
        Main::Code { .. } | Main::Words(_) => panic!("not a list"),
    };
    assert_eq!(shown(&[column("id", None)]), (2, 2));
    assert_eq!(
        shown(&[column("id", None), column("day", Some("Local day"))]),
        (3, 3)
    );
}

#[gpui::test]
fn a_types_see_button_opens_the_table_it_points_at(cx: &mut TestAppContext) {
    let similar = Similar {
        column: "orders.status".into(),
        type_name: "text".into(),
        shared: 3,
        extra: Vec::new(),
    };
    let (_, events, cx) = bench(status_type(Vec::new(), vec![similar]), ObjectKind::Type, cx);
    click("action-0", cx);
    click("action-1", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [
            ObjectEvent::Open {
                schema: "shop".into(),
                name: "orders".into(),
                kind: ObjectKind::Table,
            },
            ObjectEvent::OpenSql("DROP TYPE shop.order_status;\n".to_owned()),
        ]
    );
}

#[gpui::test]
fn a_failed_read_offers_to_try_again(cx: &mut TestAppContext) {
    let (view, events, cx) = bench(view(false, Some(false)), ObjectKind::View, cx);
    view.update(cx, |view, cx| {
        view.ready(
            Read::Failed("permission denied for view paid_orders".into()),
            cx,
        );
    });
    cx.run_until_parked();
    click("retry-object", cx);
    assert_eq!(
        events.read_with(cx, |events, _| events.clone()),
        [ObjectEvent::Refresh]
    );
}
