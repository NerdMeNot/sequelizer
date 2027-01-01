//! ⌘P's results worked out from a made-up listing and catalog, and the
//! finder driven as a person would in GPUI's test window: typed into,
//! moved through with the arrows, picked with Return.

use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext, prelude::*};
use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_engine::{Listing, Object, ObjectKind, Schema};
use sequelizer_store::{Actor, HistoryEntry, Pin};

use super::{
    Finder, FinderEvent, Line, Mode, OpenTab, Place, command_lines, distinct, named_lines,
    one_line, place_lines, results, tab_lines,
};
use crate::shell::changed::Changed;
use crate::shell::explorer::Explorer;

fn listing() -> Listing {
    let schema = |name: &str| Schema {
        name: name.into(),
        owner: "app".into(),
        can_create: true,
        busiest: None,
    };
    let object = |schema, name: &str, kind| Object {
        schema,
        name: name.into(),
        kind,
        detail: None,
        rows: None,
        bytes: None,
        care: None,
        extension: None,
    };
    let tables = (0..9).map(|i| object(1, &format!("order_part_{i}"), ObjectKind::Table));
    Listing::new(
        vec![schema("billing"), schema("shop")],
        vec![
            object(0, "invoices", ObjectKind::Table),
            object(1, "orders", ObjectKind::Table),
            object(1, "order_summary", ObjectKind::View),
            object(1, "weekly", ObjectKind::View),
            object(1, "customers", ObjectKind::Table),
        ]
        .into_iter()
        .chain(tables)
        .collect(),
    )
}

fn catalog() -> Catalog {
    Catalog::new(vec![
        Table::new(
            Name::new("shop", "orders"),
            vec![
                Column::new("id", "bigint"),
                Column::new("customer_id", "bigint"),
            ],
        ),
        Table::new(
            Name::new("shop", "customers"),
            vec![Column::new("id", "bigint"), Column::new("email", "text")],
        ),
    ])
}

/// The lines as words: captions and notes as they read, objects as
/// `schema.name`, columns as `schema.table.column`.
fn read(listing: &Listing, catalog: &Catalog, lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|line| match line {
            Line::Note(text) => format!("({text})"),
            Line::Object(at) | Line::Mention(at) => {
                let object = &listing.objects()[*at];
                let schema = &listing.schema_at(object.schema).unwrap().name;
                format!("{schema}.{}", object.name)
            }
            Line::Column { table, column } => {
                let table = &catalog.tables()[*table];
                format!(
                    "{}.{}.{}",
                    table.name.schema, table.name.table, table.columns[*column].name
                )
            }
            Line::Command(at) => format!("> {at}"),
            Line::Recall(at) => format!("recall {at}"),
            Line::Ask => "ask".to_owned(),
            Line::NewQuery => "new query".to_owned(),
            Line::Talk(at) => format!("talk {at}"),
            Line::Saved(at) => format!("saved {at}"),
            Line::Question(at) => format!("question {at}"),
            Line::Board(at) => format!("dashboard {at}"),
            Line::Place(at) => format!("place {at}"),
            Line::Elsewhere(at) => format!("elsewhere {at}"),
            Line::Tab(at) => format!("tab {at}"),
        })
        .collect()
}

fn recent(schema: &str, name: &str, kind: ObjectKind) -> Pin {
    Pin {
        schema: schema.into(),
        name: name.into(),
        kind,
    }
}

#[test]
fn with_nothing_typed_it_lists_the_pinned_then_the_recently_opened() {
    let (listing, catalog) = (listing(), catalog());
    let pins = [Pin {
        schema: "shop".into(),
        name: "orders".into(),
        kind: ObjectKind::Table,
    }];
    let recents = [
        recent("shop", "weekly", ObjectKind::View),
        // Pinned already, and dropped since: neither is listed again.
        recent("shop", "orders", ObjectKind::Table),
        recent("shop", "gone", ObjectKind::Table),
    ];
    let lines = results(&listing, Some(&catalog), &pins, &recents, "", &[]);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["shop.orders", "shop.weekly"]
    );
    let lines = results(&listing, Some(&catalog), &[], &[], "", &[]);
    assert_eq!(read(&listing, &catalog, &lines), [] as [&str; 0]);
}

#[test]
fn matches_are_grouped_by_kind_best_group_first_with_columns_and_mentions() {
    let (listing, catalog) = (listing(), catalog());
    let weekly = listing
        .position("shop", "weekly", ObjectKind::View)
        .unwrap();
    let summary = listing
        .position("shop", "order_summary", ObjectKind::View)
        .unwrap();
    // Both views mention "order"; one is listed by its name already.
    let lines = results(
        &listing,
        Some(&catalog),
        &[],
        &[],
        "order",
        &[weekly, summary],
    );
    assert_eq!(
        read(&listing, &catalog, &lines),
        [
            "shop.orders",
            "shop.order_part_0",
            "shop.order_part_1",
            "shop.order_part_2",
            "shop.order_part_3",
            "shop.order_part_4",
            "(and 4 more: type more of the name)",
            "shop.order_summary",
            "shop.weekly",
        ]
    );
    // Columns named it exactly come first, then those with a word that
    // starts with it.
    let lines = results(&listing, Some(&catalog), &[], &[], "id", &[]);
    assert_eq!(
        read(&listing, &catalog, &lines),
        [
            "shop.customers.id",
            "shop.orders.id",
            "shop.orders.customer_id",
        ]
    );
    // A group of objects that matches as well as the columns goes first.
    let lines = results(&listing, Some(&catalog), &[], &[], "customer", &[]);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["shop.customers", "shop.orders.customer_id"]
    );
}

#[test]
fn a_dot_narrows_objects_by_schema_and_columns_by_table() {
    let (listing, catalog) = (listing(), catalog());
    let lines = results(&listing, Some(&catalog), &[], &[], "customers.id", &[]);
    assert_eq!(read(&listing, &catalog, &lines), ["shop.customers.id"]);
    let lines = results(&listing, Some(&catalog), &[], &[], "bill.inv", &[]);
    assert_eq!(read(&listing, &catalog, &lines), ["billing.invoices"]);
}

#[test]
fn nothing_found_offers_the_closest_name() {
    let (listing, catalog) = (listing(), catalog());
    let lines = results(&listing, Some(&catalog), &[], &[], "invoxes", &[]);
    assert_eq!(
        read(&listing, &catalog, &lines),
        [
            "(Nothing matches “invoxes”. The closest name:)",
            "billing.invoices"
        ]
    );
    let lines = results(&listing, None, &[], &[], "zzzzzz", &[]);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["(Nothing matches “zzzzzz”)"]
    );
}

// ---- Driven in a window ----

fn bench(
    cx: &mut TestAppContext,
) -> (
    Entity<Finder>,
    Entity<Vec<FinderEvent>>,
    &mut VisualTestContext,
) {
    cx.update(|cx| {
        crate::field::bind_keys(cx);
        super::bind_keys(cx);
    });
    let (finder, cx) = cx.add_window_view(|window, cx| {
        let explorer = cx.new(|cx| {
            let shared = (
                cx.new(|_| Changed::default()),
                cx.new(|_| crate::shell::uses::Uses::default()),
            );
            let mut explorer = Explorer::new(shared, window, cx);
            explorer.show(listing(), Vec::new(), cx);
            explorer.set_catalog(Arc::new(catalog()), cx);
            explorer
        });
        Finder::new(explorer, window, cx)
    });
    let events = cx.new(|_| Vec::new());
    cx.update(|window, cx| {
        // The handle the subscription keeps, to note each event.
        let noted = events.clone();
        cx.subscribe(&finder, move |_, event: &FinderEvent, cx| {
            noted.update(cx, |events, _| events.push(event.clone()));
        })
        .detach();
        finder.update(cx, |finder, cx| {
            finder.open("", Mode::Go, (true, all()), window, cx);
        });
    });
    cx.run_until_parked();
    (finder, events, cx)
}

fn opened(name: &str, kind: ObjectKind, beside: bool) -> FinderEvent {
    FinderEvent::Open {
        schema: "shop".into(),
        name: name.into(),
        kind,
        beside,
    }
}

#[gpui::test]
fn typing_then_return_opens_the_best_match_and_the_arrows_move(cx: &mut TestAppContext) {
    let (_, events, cx) = bench(cx);
    cx.simulate_input("orders");
    cx.simulate_keystrokes("enter");
    // Down moves to the next match; up comes back.
    cx.simulate_keystrokes("down shift-enter");
    cx.simulate_keystrokes("up enter escape");
    let events = events.read_with(cx, |events, _| events.clone());
    let picked: Vec<&FinderEvent> = events
        .iter()
        .filter(|e| !matches!(e, FinderEvent::Typed))
        .collect();
    assert_eq!(
        picked,
        [
            &opened("orders", ObjectKind::Table, false),
            &opened("order_summary", ObjectKind::View, true),
            &opened("orders", ObjectKind::Table, false),
            &FinderEvent::Closed,
        ]
    );
    // Each change of the text asks for a definition search.
    assert!(events.contains(&FinderEvent::Typed));
}

#[gpui::test]
fn a_column_opens_its_table_and_a_click_opens_its_line(cx: &mut TestAppContext) {
    let (finder, events, cx) = bench(cx);
    cx.simulate_input("email");
    cx.simulate_keystrokes("enter");
    // The pick is remembered: the empty box lists it next time.
    let explorer = finder.read_with(cx, |finder, _| finder.explorer.clone());
    explorer.update(cx, |explorer, cx| {
        explorer.opened("shop", "customers", ObjectKind::Table, cx);
    });
    cx.update(|window, cx| {
        finder.update(cx, |finder, cx| {
            finder.open("", Mode::Go, (true, all()), window, cx);
        });
    });
    cx.run_until_parked();
    let lines = finder.read_with(cx, |finder, _| finder.lines.clone());
    assert!(matches!(lines.first(), Some(Line::Object(_))));
    let bounds = cx
        .debug_bounds("finder-0")
        .expect("the recent line is drawn");
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    let events = events.read_with(cx, |events, _| events.clone());
    let picked: Vec<&FinderEvent> = events
        .iter()
        .filter(|e| !matches!(e, FinderEvent::Typed))
        .collect();
    assert_eq!(
        picked,
        [
            &opened("customers", ObjectKind::Table, false),
            &opened("customers", ObjectKind::Table, false),
        ]
    );
}

const LABELS: [&str; 4] = [
    "Run the statement",
    "Run them all",
    "New query tab",
    "Close tab",
];

#[test]
fn commands_with_nothing_typed_list_the_most_used_then_what_ran() {
    let (listing, catalog) = (listing(), catalog());
    let labels = [
        "one", "two", "three", "four", "five", "six", "seven", "eight",
    ];
    let lines = command_lines(&labels, 1, &listing, "", true);
    assert_eq!(
        read(&listing, &catalog, &lines),
        [
            "> 0",
            "> 1",
            "> 2",
            "> 3",
            "> 4",
            "> 5",
            "(Type to find 2 more commands)",
            "recall 0",
            "ask"
        ]
    );
}

#[test]
fn where_ai_is_off_nothing_offers_to_ask() {
    let (listing, catalog) = (listing(), catalog());
    let lines = command_lines(&LABELS, 0, &listing, "", false);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["> 0", "> 1", "> 2", "> 3"]
    );
    let its = crate::shortcuts::commands(all())
        .into_iter()
        .filter(|(_, action)| crate::shortcuts::is_ai(action.as_ref()))
        .count();
    assert_eq!(
        its, 4,
        "the inline edit, Converse, a new conversation and its copy"
    );
}

#[test]
fn commands_with_nothing_typed_list_every_command_then_asking() {
    let (listing, catalog) = (listing(), catalog());
    let lines = command_lines(&LABELS, 2, &listing, "", true);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["> 0", "> 1", "> 2", "> 3", "recall 0", "recall 1", "ask"]
    );
}

#[test]
fn commands_typed_match_by_name_best_first_then_objects() {
    let (listing, catalog) = (listing(), catalog());
    let lines = command_lines(&LABELS, 0, &listing, "tab", true);
    assert_eq!(read(&listing, &catalog, &lines), ["> 2", "> 3", "ask"]);
    let lines = command_lines(&LABELS, 1, &listing, "orders", true);
    assert_eq!(
        read(&listing, &catalog, &lines),
        ["recall 0", "shop.orders", "shop.order_summary", "ask"]
    );
}

#[test]
fn the_assistant_line_can_be_picked() {
    assert!(Line::Ask.pickable());
    assert!(Line::Command(0).pickable());
    assert!(Line::Recall(0).pickable());
}

fn ran(id: i64, sql: &str) -> HistoryEntry {
    HistoryEntry {
        id,
        ran_at: id,
        sql: sql.into(),
        actor: Actor::Person,
        duration_ms: 1,
        rows: None,
        error: None,
    }
}

#[test]
fn a_statement_run_again_is_recalled_once() {
    let kept = distinct(
        vec![
            ran(4, "select 1"),
            ran(3, "select 2"),
            ran(2, "select 1"),
            ran(1, "select 3"),
        ],
        2,
    );
    let ids: Vec<i64> = kept.iter().map(|e| e.id).collect();
    assert_eq!(ids, [4, 3]);
}

#[test]
fn a_recalled_statement_reads_on_one_line() {
    assert_eq!(
        one_line("select *\n  from orders\twhere id = 1"),
        "select * from orders where id = 1"
    );
}

#[gpui::test]
fn commands_are_matched_as_typed_and_picked_by_index(cx: &mut TestAppContext) {
    let (finder, events, cx) = bench(cx);
    cx.update(|window, cx| {
        finder.update(cx, |finder, cx| {
            finder.open("", Mode::Commands, (true, all()), window, cx);
        });
    });
    cx.simulate_input("run them");
    cx.simulate_keystrokes("enter");
    let events = events.read_with(cx, |events, _| events.clone());
    let picked: Vec<&FinderEvent> = events
        .iter()
        .filter(|e| !matches!(e, FinderEvent::Typed))
        .collect();
    let [FinderEvent::Command(index)] = picked[..] else {
        panic!("one command picked, not {picked:?}");
    };
    let name = finder.read_with(cx, |finder, _| {
        finder.command(*index).map(gpui::Action::name)
    });
    assert_eq!(name, Some("sql_editor::RunAll"));
}

#[test]
fn saved_sql_is_found_by_name_best_first() {
    let names = ["refunds without reason", "stuck orders", "orders by day"];
    let lines = named_lines(&names, "orders", 5, Line::Saved);
    let found: Vec<usize> = lines
        .iter()
        .filter_map(|l| match l {
            Line::Saved(at) => Some(*at),
            _ => None,
        })
        .collect();
    // A name starting with it before one with it as a word.
    assert_eq!(found, [2, 1]);
    assert_eq!(named_lines(&names, "", 5, Line::Saved).len(), 0);
    assert_eq!(named_lines(&names, "zzz", 5, Line::Saved).len(), 0);
}

fn place(id: i64, name: &str, environment: &str) -> Place {
    use sequelizer_engine::{AiAccess, Engine, TlsMode};
    use sequelizer_store::{Environment, Group, PasswordFrom, SavedConnection};
    Place {
        saved: SavedConnection {
            id,
            name: name.into(),
            engine: Engine::Postgres,
            host: "db".into(),
            port: 5432,
            database: "orders".into(),
            user: "me".into(),
            tls: TlsMode::Verify,
            environment: Environment::starting(environment).unwrap(),
            ai_access: AiAccess::Read,
            way: None,
            server_version: None,
            last_used_at: None,
            group: Group {
                id,
                name: name.into(),
            },
            replica: false,
            apart: None,
            password: PasswordFrom::System,
            lake: None,
            keys: None,
            file: None,
        },
        window: false,
        here: false,
    }
}

#[test]
fn go_to_anything_lists_connections_by_name_then_by_environment() {
    let places = [
        place(1, "orders staging", "staging"),
        place(2, "orders", "production"),
        place(3, "billing", "production"),
        place(4, "production reports", "development"),
    ];
    // By name first ("production reports"), then by environment.
    assert_eq!(
        place_lines(&places, "production"),
        [Line::Place(3), Line::Place(1), Line::Place(2),]
    );
    assert_eq!(place_lines(&places, "bill"), [Line::Place(2)]);
    // Nothing typed, or nothing matching: no connections listed.
    assert_eq!(place_lines(&places, ""), []);
    assert_eq!(place_lines(&places, "zzz"), []);
}

#[test]
fn go_to_anything_lists_open_tabs_by_title_then_their_sql() {
    let tab = |number: u32, here: bool, title: &str, line: &str| OpenTab {
        window: u64::from(here),
        here,
        number,
        title: title.to_owned().into(),
        line: line.to_owned().into(),
        text: format!("{line}\nJOIN customers").to_lowercase().into(),
        place: "staging".into(),
    };
    let tabs = [
        tab(
            3,
            false,
            "invoices by status",
            "SELECT status, count(*) FROM invoices",
        ),
        tab(2, true, "Query 2", "SELECT * FROM invoices"),
        tab(4, false, "Query 4", "SELECT 1"),
    ];
    // By title first, then by SQL; this window's before others' at a tie.
    assert_eq!(tab_lines(&tabs, "invoices"), [Line::Tab(0), Line::Tab(1),]);
    // Anywhere in its SQL, after those.
    assert_eq!(tab_lines(&tabs, "Customers").len(), 3);
    assert_eq!(tab_lines(&tabs, ""), []);
    assert_eq!(tab_lines(&tabs, "zzz"), []);
}

/// Asking what was typed is one press from anywhere in the list, and a
/// new query is always the last line.
#[gpui::test]
fn asking_and_a_new_query_are_always_at_the_foot(cx: &mut TestAppContext) {
    let (finder, events, cx) = bench(cx);
    cx.simulate_input("orders");
    let lines = finder.read_with(cx, |finder, _| finder.lines.clone());
    assert_eq!(lines[lines.len() - 2..], [Line::Ask, Line::NewQuery]);
    cx.simulate_keystrokes("cmd-enter");
    cx.update(|window, cx| {
        finder.update(cx, |finder, cx| {
            finder.open("", Mode::Go, (false, all()), window, cx);
        });
    });
    cx.run_until_parked();
    let lines = finder.read_with(cx, |finder, _| finder.lines.clone());
    assert_eq!(lines, [Line::NewQuery], "AI is off");
    cx.simulate_keystrokes("cmd-enter enter");
    let events = events.read_with(cx, |events, _| events.clone());
    let picked: Vec<&FinderEvent> = events
        .iter()
        .filter(|e| !matches!(e, FinderEvent::Typed))
        .collect();
    assert_eq!(
        picked,
        [&FinderEvent::Ask("orders".into()), &FinderEvent::NewQuery]
    );
}

/// What a search finds later never moves a choice already made.
#[gpui::test]
fn what_is_found_later_leaves_the_chosen_line_chosen(cx: &mut TestAppContext) {
    let (finder, _, cx) = bench(cx);
    cx.simulate_input("order");
    cx.simulate_keystrokes("down down");
    let chosen = |finder: &Finder| finder.lines[finder.selected.unwrap()].clone();
    let before = finder.read_with(cx, |finder, _| chosen(finder));
    finder.update(cx, Finder::refresh);
    assert_eq!(finder.read_with(cx, |finder, _| chosen(finder)), before);
    // Typing again starts from the best match.
    cx.simulate_input("s");
    assert_eq!(finder.read_with(cx, |finder, _| finder.selected), Some(0));
}

/// What a PostgreSQL server can do.
fn all() -> sequelizer_engine::Capabilities {
    let engine = sequelizer_engine::Engine::Postgres;
    engine.capabilities(engine.oldest_supported())
}
