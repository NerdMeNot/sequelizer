//! The reader beside the rows: what it shows and follows.

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};

use sequelizer_engine::ObjectKind;

use super::dashboards::run_query;
use super::{click, open, shop_converse, until, wait};
use crate::io::Io;
use crate::shell::Shell;
use crate::shell::reader::ReaderView;

const VALUES: &str = r"SELECT n AS id, json_build_object('n', n, 'device',
    json_build_object('os', 'iOS', 'tags', json_build_array('a', 'b'))) AS doc
    FROM generate_series(1, 5) n";

fn reader(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<ReaderView> {
    shell.read_with(cx, |s, _| s.reader.view.clone())
}

fn pick(shell: &Entity<Shell>, row: u64, column: usize, cx: &mut VisualTestContext) {
    let grid = shell.read_with(cx, |s, _| s.active_tab().unwrap().shown().clone());
    cx.update(|window, cx| {
        grid.update(cx, |grid, cx| grid.pick(row, column, cx));
        grid.read(cx).focus_handle(cx).focus(window, cx);
    });
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> String {
    click("reader-copy", cx);
    cx.read_from_clipboard().unwrap().text().unwrap()
}

fn drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
fn the_reader_follows_the_rows(cx: &mut TestAppContext) {
    cx.update(crate::shell::bind_peek_keys);
    cx.update(crate::shell::bind_reader_keys);
    cx.update(crate::grid::bind_keys);
    let (shell, _sent, cx) = shop_converse("sqz_window_reader", cx);
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    run_query(&shell, VALUES, cx);
    pick(&shell, 1, 1, cx);
    cx.simulate_keystrokes("alt-space");
    assert!(drawn("reader", cx));
    assert!(copied(cx).contains("\"n\": 2,"));

    // The keys are still the rows'.
    cx.simulate_keystrokes("down");
    assert!(copied(cx).contains("\"n\": 3,"));
    click("reader-up", cx);
    assert!(copied(cx).contains("\"n\": 2,"));

    // Folded, what is in it isn't drawn; what is found in it opens it.
    assert!(drawn("reader-line-3", cx));
    click("reader-fold-2", cx);
    assert!(!drawn("reader-line-3", cx));
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input("ios");
    cx.run_until_parked();
    assert!(drawn("reader-line-3", cx));

    // A member gives its path.
    click("reader-line-3", cx);
    click("reader-copy-path", cx);
    let path = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(path.contains("device") && path.contains("os"), "{path}");

    // Put away, the keyboard is the rows' again.
    cx.simulate_keystrokes("escape");
    if drawn("reader", cx) {
        cx.simulate_keystrokes("escape");
    }
    assert!(!drawn("reader", cx));
    cx.simulate_keystrokes("down");
    let grid = shell.read_with(cx, |s, _| s.active_tab().unwrap().shown().clone());
    assert_eq!(grid.read_with(cx, |g, _| g.picked()), Some((2, 1)));
}

/// A value longer than its page holds comes whole by itself where its row's
/// key is here, and once asked where the query must run again.
#[gpui::test]
fn the_reader_reads_a_long_value_whole(cx: &mut TestAppContext) {
    let name = "sqz_window_reader_long";
    cx.update(crate::shell::bind_reader_keys);
    cx.update(crate::grid::bind_keys);
    let (shell, _sent, cx) = shop_converse(name, cx);
    let io = Io::start().unwrap();
    let setup = open(&io, name);
    let sql = "UPDATE sales.orders SET note = repeat('long ', 2000) || id";
    wait(setup.run(sql, 1)).unwrap();
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    let sql = "SELECT id, note, note || '!' AS said FROM sales.orders ORDER BY id";
    run_query(&shell, sql, cx);
    pick(&shell, 0, 1, cx);
    cx.simulate_keystrokes("alt-space");
    assert!(drawn("reader-cut", cx), "its start, and said to be");
    let view = reader(&shell, cx);
    until(cx, "the rest", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.debug_bounds("reader-cut").is_none()
    });
    assert!(copied(cx).ends_with("long 1"));

    pick(&shell, 0, 2, cx);
    until(cx, "the way to read it", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.debug_bounds("reader-read-on").is_some()
    });
    assert_eq!(copied(cx).len(), 4_096);
    click("reader-read-on", cx);
    until(cx, "the rest", |cx| cx.debug_bounds("reader-cut").is_none());
    assert!(copied(cx).ends_with("long 1!"));

    // Another tab in front has no cell picked: nothing of this one stays.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.at().is_none()));
}

/// Beside a table's rows: a member narrows them, a row read again is shown
/// as it is now, and a pull on the edge makes it as wide as that.
#[gpui::test]
fn the_reader_stands_beside_a_tables_rows(cx: &mut TestAppContext) {
    let name = "sqz_window_reader_table";
    cx.update(crate::shell::bind_reader_keys);
    cx.update(crate::grid::bind_keys);
    let (shell, _sent, cx) = shop_converse(name, cx);
    let io = Io::start().unwrap();
    let setup = open(&io, name);
    let run = |sql: &str| wait(setup.run(sql, 1)).unwrap();
    run("CREATE TABLE sales.events (id int PRIMARY KEY, doc jsonb)");
    run(r"INSERT INTO sales.events
        SELECT n, jsonb_build_object('os', CASE WHEN n = 1 THEN 'iOS' ELSE 'web' END)
        FROM generate_series(1, 4) n");
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_object(
                "sales",
                "events",
                ObjectKind::Table,
                true,
                false,
                window,
                cx,
            );
        });
    });
    until(cx, "Data", |cx| cx.debug_bounds("sub-Data").is_some());
    click("sub-Data", cx);
    let grid = shell.read_with(cx, |s, _| s.active_tab().unwrap().shown().clone());
    until(cx, "the rows", |cx| {
        grid.read_with(cx, |g, _| g.cell(0, 1).is_some())
    });
    pick(&shell, 0, 1, cx);
    cx.simulate_keystrokes("alt-space");
    assert!(copied(cx).contains("iOS"));

    // Read again, it is as the row is now.
    let sql = r#"UPDATE sales.events SET doc = '{"os": "iPadOS"}' WHERE id = 1"#;
    wait(setup.run(sql, 1)).unwrap();
    click("refresh-data", cx);
    until(cx, "the row as it is now", |cx| {
        grid.read_with(cx, |g, _| {
            g.cell(0, 1)
                .is_some_and(|(v, _)| v.is_some_and(|v| v.contains("iPadOS")))
        })
    });
    if grid.read_with(cx, |g, _| g.picked()).is_none() {
        pick(&shell, 0, 1, cx);
    }
    assert!(copied(cx).contains("iPadOS"));

    // Pulled wider by a hundred.
    let before = cx.debug_bounds("reader").unwrap().size.width;
    let edge = cx.debug_bounds("reader-edge").unwrap().center();
    let left = Some(gpui::MouseButton::Left);
    let none = gpui::Modifiers::none();
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, none);
    for by in [5., 100., 100.] {
        cx.simulate_mouse_move(edge - gpui::point(gpui::px(by), gpui::px(0.)), left, none);
    }
    cx.simulate_mouse_up(edge, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    let after = cx.debug_bounds("reader").unwrap().size.width;
    let pulled = f32::from(after - before);
    assert!((pulled - 100.).abs() < 5., "{pulled}");

    click("reader-line-1", cx);
    click("reader-filter", cx);
    until(cx, "the rows it narrows to", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        grid.read_with(cx, |g, _| g.cell(0, 1).is_some() && g.cell(1, 1).is_none())
    });
}
