//! A whole work window on a real server: `SEQUELIZER_PG_PORT=5517 cargo
//! test -p sequelizer --features server-tests`.

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_store::Scope;

use super::{ObjectTab, Shell, ShowOverview};
use crate::db::server_tests::{target, wait};
use crate::db::{Connection, Credentials, Password};
use crate::io::Io;
use crate::local::Local;
use crate::windows::Opening;

const DATABASE: &str = "sqz_window_overview";

/// Lets the window's tasks run until `done` says so, for up to fifteen
/// seconds.
fn until(cx: &mut VisualTestContext, what: &str, done: impl Fn(&mut VisualTestContext) -> bool) {
    let started = Instant::now();
    while !done(cx) {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "timed out: {what}"
        );
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn open(io: &Io, database: &str) -> Connection {
    let mut target = target();
    target.database = database.into();
    wait(Connection::open(
        io,
        target,
        Credentials::password(Password::Given("sqz".into())),
    ))
    .unwrap()
}

/// How many tabs are the Overview, and whether the active one is.
fn overviews(shell: &Entity<Shell>, cx: &VisualTestContext) -> (usize, bool) {
    shell.read_with(cx, |shell, _| {
        let is = |i: usize| {
            shell
                .tabs
                .get(i)
                .and_then(|t| t.object.as_ref())
                .is_some_and(ObjectTab::is_overview)
        };
        (
            (0..shell.tabs.len()).filter(|&i| is(i)).count(),
            is(shell.active),
        )
    })
}

/// The changes the open Overview shows.
fn changes(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, cx| {
        shell
            .tabs
            .iter()
            .find_map(|t| t.object.as_ref()?.overview())
            .map_or_default(|view| view.read(cx).changes())
    })
}

#[gpui::test]
fn the_overview_opens_from_the_database_menu_once_and_shows_what_changed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        format!("CREATE DATABASE {DATABASE}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, DATABASE);
    wait(setup.run(
        "CREATE TABLE public.orders (id int PRIMARY KEY, status text); \
         INSERT INTO public.orders SELECT g, 'paid' FROM generate_series(1, 500) g; \
         ANALYZE public.orders",
        1,
    ))
    .unwrap();
    drop(setup);

    // The catalog this Mac saw last time: orders without status, and a
    // table since dropped.
    let local = Local::start(None).unwrap();
    let before = Catalog::new(vec![
        Table::new(
            Name::new("public", "gone"),
            vec![Column::new("id", "integer")],
        ),
        Table::new(
            Name::new("public", "orders"),
            vec![Column::new("id", "integer")],
        ),
    ]);
    let seeded = local.ask(move |store| {
        let scope = Scope {
            connection: "dev",
            database: DATABASE,
        };
        store.note_catalog(scope, "old", &before, std::time::SystemTime::now())
    });
    wait(seeded).unwrap().unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::shell::bind_keys(cx);
    });

    let mut target = target();
    target.database = DATABASE.into();
    let opening = Opening::Connect {
        target,
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    // Read, not only asked for: the listing's arrival redraws the explorer,
    // and a click on its menu before then can land on nothing.
    until(cx, "the explorer's listing", |cx| {
        cx.debug_bounds("scope-database").is_some()
            && shell.read_with(cx, |s, cx| {
                s.link.connection().is_some() && s.explorer.read(cx).is_listed()
            })
    });

    // The database menu's first item opens it. The listing may still be
    // settling as the chip shows: click until the menu is open.
    until(cx, "the database menu", |cx| {
        if cx.debug_bounds("database-overview").is_none() {
            click("scope-database", cx);
        }
        cx.debug_bounds("database-overview").is_some()
    });
    click("database-overview", cx);
    assert_eq!(overviews(&shell, cx), (1, true));
    until(cx, "the overview's figures", |cx| {
        cx.debug_bounds("refresh-overview").is_some() && cx.debug_bounds("largest-0").is_some()
    });

    // Asked again (View › Database Overview, ⌘K): the same tab, not another.
    let tabs = shell.read_with(cx, |s, _| s.tabs.len());
    cx.dispatch_action(ShowOverview);
    cx.run_until_parked();
    assert_eq!(overviews(&shell, cx), (1, true));
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs);

    // The catalog read on connecting was compared with the one seeded,
    // whichever finished first.
    until(cx, "the changes", |cx| changes(&shell, cx).len() == 2);
    let mut seen = changes(&shell, cx);
    seen.sort();
    assert_eq!(
        seen,
        ["Table public.gone dropped", "public.orders: status added",]
    );

    cx.update(|window, _| window.remove_window());
    drop(shell);
    wait(admin.run(
        &format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        1,
    ))
    .unwrap();
}

/// The assistant's "Looking at" follows the tab: a table opened from the
/// explorer, then the Overview. Both set the tab's screen after the tab
/// is shown, and the tray once read before that, showing the last tab's.
#[gpui::test]
fn the_assistants_tray_follows_what_the_tab_shows(cx: &mut TestAppContext) {
    const TRAY: &str = "sqz_window_tray";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {TRAY} WITH (FORCE)"),
        format!("CREATE DATABASE {TRAY}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, TRAY);
    wait(setup.run("CREATE TABLE public.orders (id int PRIMARY KEY)", 1)).unwrap();
    drop(setup);
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::shell::bind_keys(cx);
    });
    let mut target = target();
    target.database = TRAY.into();
    let opening = Opening::Connect {
        target,
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    let tray = |cx: &VisualTestContext| -> Vec<(String, String)> {
        shell.read_with(cx, |s, cx| {
            s.assistant
                .read(cx)
                .tray()
                .iter()
                .map(|chip| (chip.label.to_owned(), chip.text.to_string()))
                .collect()
        })
    };
    cx.dispatch_action(super::ToggleAssistant);
    cx.run_until_parked();
    assert_eq!(
        tray(cx).first().map(|(label, _)| label.as_str()),
        Some("SQL")
    );

    shell.update_in(cx, |shell, window, cx| {
        shell.open_object(
            "public",
            "orders",
            sequelizer_engine::ObjectKind::Table,
            true,
            true,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(tray(cx), [("Table".to_owned(), "public.orders".to_owned())]);

    cx.dispatch_action(ShowOverview);
    cx.run_until_parked();
    assert_eq!(
        tray(cx),
        [("Screen".to_owned(), "Database overview".to_owned())]
    );

    cx.update(|window, _| window.remove_window());
    drop(shell);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {TRAY} WITH (FORCE)"), 1)).unwrap();
}

/// A question asked before the database's tables are read waits for them,
/// and is asked once they are; with no model set up, the answer says so
/// and offers the page that picks one. A waiting question can be taken
/// back.
#[gpui::test]
fn a_question_waits_for_the_tables_and_a_failure_says_where_to_fix_it(cx: &mut TestAppContext) {
    use super::assistant::State;
    use crate::settings::Page;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::shell::bind_keys(cx);
    });
    let opening = Opening::Connect {
        target: target(),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    cx.run_until_parked();
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    // As when the window moves to another database: the tables are read again.
    assistant.update(cx, |assistant, cx| {
        let place = assistant.place().cloned().unwrap();
        assistant.set_place(place, cx);
        assert!(assistant.ask("How many orders are there?", cx));
    });
    assistant.read_with(cx, |assistant, _| {
        assert_eq!(assistant.asked_count(), 0);
        assert_eq!(assistant.queued(), Some("How many orders are there?"));
        assert!(assistant.reading_tables());
    });

    assistant.update(cx, |assistant, cx| {
        assistant.set_catalog(std::sync::Arc::default(), cx);
    });
    until(cx, "the answer to fail", |cx| {
        assistant.read_with(cx, |a, _| {
            matches!(a.last_state(), Some(State::Failed { .. }))
        })
    });
    assistant.read_with(cx, |assistant, _| {
        assert_eq!(assistant.asked_count(), 1);
        assert_eq!(assistant.queued(), None);
        let Some(State::Failed { trouble, settings }) = assistant.last_state() else {
            unreachable!()
        };
        assert!(trouble.said.contains("No model"), "{}", trouble.said);
        assert_eq!(*settings, Some(Page::Pick(sequelizer_ai::Job::Answers)));
    });

    assistant.update(cx, |assistant, cx| {
        let place = assistant.place().cloned().unwrap();
        assistant.set_place(place, cx);
        assistant.ask("Which table is biggest?", cx);
        assistant.unqueue(cx);
        assistant.set_catalog(std::sync::Arc::default(), cx);
    });
    cx.run_until_parked();
    assistant.read_with(cx, |assistant, _| {
        assert_eq!(
            assistant.asked_count(),
            0,
            "a question taken back isn't asked"
        );
    });
}
