//! What leaving would lose is asked about first, however one leaves.

use sequelizer_engine::ObjectKind;

use super::*;
use crate::frame::Closing;
use crate::grid::ResultGrid;

/// A window on a database of its own, with a small table that has a key.
fn window_with<'a>(
    database: &'static str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(crate::grid::bind_keys);
    cx.update(crate::field::bind_keys);
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
        format!("CREATE DATABASE {database}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, database);
    let made = "CREATE TABLE orders (id int PRIMARY KEY, status text);
                CREATE TABLE refunds (id int PRIMARY KEY, status text);
                INSERT INTO orders VALUES (1, 'new'), (2, 'paid')";
    wait(setup.run(made, 1)).unwrap();
    drop(setup);
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, database);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        crate::shell::bind_finder_keys(cx);
    });
    reopen(&saved, cx)
}

fn grid(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<ResultGrid> {
    shell.read_with(cx, |s, _| Entity::clone(&s.active_tab().unwrap().results))
}

fn changes(shell: &Entity<Shell>, cx: &VisualTestContext) -> usize {
    let grid = grid(shell, cx);
    grid.read_with(cx, |grid, _| grid.edits().counts().edits())
}

/// Opens `orders` as a click in the list does, and types into a cell.
fn edit_a_cell(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.open_object(
            "public",
            "orders",
            ObjectKind::Table,
            false,
            false,
            window,
            cx,
        );
    });
    until(cx, "the table", |cx| cx.debug_bounds("sub-Data").is_some());
    click("sub-Data", cx);
    let rows = grid(shell, cx);
    until(cx, "its rows", |cx| {
        rows.read_with(cx, |grid, _| grid.can_change("status"))
    });
    rows.update_in(cx, |grid, window, cx| {
        gpui::Focusable::focus_handle(grid, cx).focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("right right enter cmd-a");
    cx.simulate_input("cancelled");
}

pub(super) fn begin(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.new_tab("BEGIN", window, cx);
        let tab = s.active_tab().unwrap();
        let (number, editor) = (tab.number, Entity::clone(&tab.editor));
        s.run(number, &editor, std::slice::from_ref(&(0..5)), cx);
    });
    until(cx, "the transaction", |cx| {
        shell.read_with(cx, |s, _| s.txn.state().is_open())
    });
}

/// A click on another table shows it in the preview's tab: one with changes
/// is no preview any more, so they are neither lost nor committed there.
#[gpui::test]
fn a_tab_with_changes_is_neither_taken_nor_closed_unasked(cx: &mut TestAppContext) {
    let (shell, cx) = window_with("sqz_window_closing", cx);
    edit_a_cell(&shell, cx);
    // Still typed in: closing would lose it too.
    shell.update_in(cx, |s, window, cx| s.ask_close(s.active, window, cx));
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    let orders = grid(&shell, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(changes(&shell, cx), 1);

    shell.update_in(cx, |s, window, cx| {
        s.open_object(
            "public",
            "refunds",
            ObjectKind::Table,
            false,
            false,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_ne!(grid(&shell, cx), orders, "a tab of its own");
    assert_eq!(changes(&shell, cx), 0);

    let tabs = shell.update_in(cx, |s, window, cx| {
        let at = s.tabs.iter().position(|tab| tab.results == orders).unwrap();
        s.ask_close(at, window, cx);
        s.tabs.len()
    });
    let (_, detail) = cx.pending_prompt().unwrap();
    assert_eq!(detail, "1 change to orders isn\u{2019}t committed yet.");
    cx.simulate_prompt_answer("Close Anyway");
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs - 1);
}

/// Quitting, closing and another database each ask about the transaction
/// and the changes; staying keeps both, and going on takes neither along.
#[gpui::test]
fn whatever_leaves_asks_first(cx: &mut TestAppContext) {
    let (shell, cx) = window_with("sqz_window_leaving", cx);
    let nothing = shell.update_in(cx, |s, window, cx| {
        s.ask_before(Closing::App, window, cx).is_none()
    });
    assert!(nothing, "nothing would be lost");
    edit_a_cell(&shell, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(changes(&shell, cx), 1);
    begin(&shell, cx);
    for closing in [Closing::Window, Closing::App, Closing::Database] {
        let asked = shell.update_in(cx, |s, window, cx| s.ask_before(closing, window, cx));
        assert!(asked.is_some());
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(
            title.contains("loses work on sqz_window_leaving"),
            "{title}"
        );
        assert!(detail.contains("1 change to orders"), "{detail}");
        assert!(detail.contains("A transaction is open."), "{detail}");
        cx.simulate_prompt_answer("Cancel");
    }
    shell.update_in(cx, |s, window, cx| {
        s.change_database("postgres", crate::shell::Login::AsOpen, window, cx);
    });
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.link.connection().unwrap().database(),
            "sqz_window_leaving"
        );
        assert!(s.txn.state().is_open());
    });
    shell.update_in(cx, |s, window, cx| {
        s.change_database("postgres", crate::shell::Login::AsOpen, window, cx);
    });
    cx.simulate_prompt_answer("Go On Anyway");
    until(cx, "the other database", |cx| {
        shell.read_with(cx, |s, _| {
            s.link
                .connection()
                .is_some_and(|c| c.database() == "postgres")
        })
    });
    shell.read_with(cx, |s, cx| {
        assert!(!s.txn.state().is_open());
        let left = s.tabs.iter().map(|tab| tab.results.read(cx).unkept(cx));
        assert_eq!(
            left.sum::<usize>(),
            0,
            "never committed to another database"
        );
    });
}

/// Several statements, and the window moves to another database during the
/// first: that one is told and recorded where it ran, and the rest never
/// run anywhere.
#[gpui::test]
fn a_run_is_left_behind_with_its_database(cx: &mut TestAppContext) {
    const HERE: &str = "sqz_window_run_left";
    let (shell, cx) = window_with(HERE, cx);
    shell.update_in(cx, |s, window, cx| {
        s.new_tab(
            "UPDATE orders SET status = 'kept' FROM pg_sleep(1.5); CREATE TABLE astray (id int)",
            window,
            cx,
        );
    });
    cx.dispatch_action(crate::editor::RunAll);
    let running = |s: &Shell| s.active_tab().unwrap().running.is_some();
    until(cx, "the first to run", |cx| {
        shell.read_with(cx, |s, _| running(s))
    });
    let asked = shell.update_in(cx, |s, window, cx| s.ask_before(Closing::App, window, cx));
    assert!(asked.is_some());
    let (_, detail) = cx.pending_prompt().unwrap();
    assert!(detail.contains("1 statement of"), "{detail}");
    assert!(detail.contains("may still finish"), "{detail}");
    cx.simulate_prompt_answer("Cancel");

    shell.update_in(cx, |s, window, cx| {
        s.change_database("postgres", crate::shell::Login::AsOpen, window, cx);
    });
    let (_, detail) = cx.pending_prompt().unwrap();
    assert!(!detail.contains("may still finish"), "{detail}");
    cx.simulate_prompt_answer("Go On Anyway");
    until(cx, "the other database, and the first over", |cx| {
        shell.read_with(cx, |s, _| {
            let on = s
                .link
                .connection()
                .is_some_and(|c| c.database() == "postgres");
            on && !running(s)
        })
    });
    cx.run_until_parked();
    let words = shell.read_with(cx, |s, _| s.active_tab().unwrap().batch.words(false));
    assert_eq!(
        words.unwrap().0,
        "Moved to another database \u{b7} 1 of 2 not run"
    );
    let ran = wait(cx.read(|cx| {
        cx.global::<Local>().ask(|store| {
            let of = |database| {
                let scope = Scope {
                    connection: HERE,
                    database,
                };
                store.history(scope, None, 10).unwrap().len()
            };
            (of(HERE), of("postgres"))
        })
    }));
    assert_eq!(ran, Some((1, 0)));
    for database in [HERE, "postgres"] {
        let there = cx.read(|cx| open(cx.global::<Io>(), database));
        let made = wait(there.run("SELECT 'astray'::regclass", 1));
        assert!(made.is_err(), "it never ran on {database}");
    }
}

/// Staying after closing the last tab: what is written down is still the
/// tabs, not that there are none. A closed query comes back as it was.
#[gpui::test]
fn a_closed_query_comes_back_and_staying_keeps_the_tabs(cx: &mut TestAppContext) {
    let (shell, cx) = window_with("sqz_window_reopen", cx);
    shell.update_in(cx, |s, window, cx| s.new_tab("SELECT 41 + 1", window, cx));
    cx.simulate_keystrokes("cmd-w cmd-shift-t");
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let tab = s.active_tab().unwrap();
        assert_eq!(tab.editor.read(cx).text(), "SELECT 41 + 1");
        assert!(tab.last.is_none(), "unrun");
    });
    begin(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        while s.tabs.len() > 1 {
            s.close_tab(0, window, cx);
        }
        s.close_tab(0, window, cx);
    });
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    shell.update(cx, |s, _| assert!(!s.was_emptied()));
}

/// ⌘K closed again leaves the page it was opened over, and gives it the
/// keyboard back.
#[gpui::test]
fn escaping_the_finder_stays_on_the_page(cx: &mut TestAppContext) {
    let (shell, cx) = window_with("sqz_window_closing_finder", cx);
    click("rail-dashboards", cx);
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown()));
    let before = cx.update(|window, cx| window.focused(cx));
    shell.update_in(cx, |s, window, cx| {
        s.find("", crate::shell::finder::Mode::Commands, window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown() && !s.finding));
    assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
}

/// Renamed in Connections while its window is open: what is kept from then
/// on is kept under the new name, where the rest was moved.
#[gpui::test]
fn a_renamed_connection_keeps_under_its_new_name(cx: &mut TestAppContext) {
    let (shell, cx) = window_with("sqz_window_closing_renamed", cx);
    let mut saved = shell.read_with(cx, |s, _| s.saved.clone().unwrap());
    saved.name = "another name".into();
    shell.update(cx, |s, cx| s.moved_to(saved, cx));
    cx.run_until_parked();
    let (connection, database) = shell.read_with(cx, |s, _| {
        let scope = s.link.scope();
        (scope.connection.to_owned(), scope.database.to_owned())
    });
    assert_eq!(connection, "another name");
    assert_eq!(database, "sqz_window_closing_renamed");
}
