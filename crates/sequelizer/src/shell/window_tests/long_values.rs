//! Values longer than a page holds, read whole from a query's rows.

use gpui::{Entity, TestAppContext, VisualTestContext, point, px};

use super::dashboards::run_query;
use super::{click, open, shop_converse, until, wait};
use crate::grid::ResultEvent;
use crate::io::Io;
use crate::shell::Shell;

/// Peeks at a cell of the result in front.
fn peek(shell: &Entity<Shell>, row: u64, column: usize, cx: &mut VisualTestContext) {
    let grid = shell.read_with(cx, |s, _| s.active_tab().unwrap().shown().clone());
    grid.update(cx, |_, cx| {
        cx.emit(ResultEvent::Peek {
            row,
            column,
            anchor: point(px(300.), px(300.)),
        });
    });
    cx.run_until_parked();
}

fn long_notes(name: &str) {
    let io = Io::start().unwrap();
    let setup = open(&io, name);
    let sql = "UPDATE sales.orders SET note = repeat('long ', 2000) || id";
    wait(setup.run(sql, 1)).unwrap();
}

/// The value copied from the peek, once the rest of it is read.
fn copied(cx: &mut VisualTestContext) -> String {
    until(cx, "the rest", |cx| cx.debug_bounds("peek-cut").is_none());
    click("peek-copy", cx);
    let text = cx.read_from_clipboard().unwrap().text().unwrap();
    cx.simulate_keystrokes("escape");
    text
}

/// With the table's key in the result, the rest is read by itself; without,
/// the peek says it has only the start, and reads on when pressed.
#[gpui::test]
fn a_long_value_of_a_query_is_read_whole(cx: &mut TestAppContext) {
    let name = "sqz_window_long_values";
    cx.update(crate::shell::bind_peek_keys);
    let (shell, _sent, cx) = shop_converse(name, cx);
    long_notes(name);
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    run_query(
        &shell,
        "SELECT note, id FROM sales.orders ORDER BY id DESC",
        cx,
    );
    peek(&shell, 2, 0, cx);
    let whole = copied(cx);
    assert_eq!(whole.len(), 10_002);
    assert!(whole.ends_with("long 18"));

    // Every value starts the same way: the row's other values tell it.
    run_query(
        &shell,
        "SELECT id + 0 AS n, note || '!' AS said FROM sales.orders",
        cx,
    );
    peek(&shell, 4, 1, cx);
    until(cx, "the way to read it", |cx| {
        cx.debug_bounds("peek-read-on").is_some()
    });
    click("peek-copy", cx);
    let start = cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(start.len(), 4_096, "its start, and said to be");
    click("peek-read-on", cx);
    let whole = copied(cx);
    let grid = shell.read_with(cx, |s, _| s.active_tab().unwrap().shown().clone());
    let n = grid.read_with(cx, |g, _| g.cell(4, 0).unwrap().0.unwrap().to_owned());
    assert!(whole.ends_with(&format!("long {n}!")));

    // Joined to itself, the key beside it is another row's: never taken.
    let sql = "SELECT a.id, b.note FROM sales.orders a \
               JOIN sales.orders b ON b.id = a.id + 1 ORDER BY a.id";
    run_query(&shell, sql, cx);
    peek(&shell, 0, 1, cx);
    until(cx, "the way to read it", |cx| {
        cx.debug_bounds("peek-read-on").is_some()
    });
    click("peek-read-on", cx);
    assert!(copied(cx).ends_with("long 2"));

    // Nothing tells the rows apart: it says so, and gives neither.
    run_query(&shell, "SELECT note FROM sales.orders", cx);
    peek(&shell, 0, 0, cx);
    until(cx, "the way to read it", |cx| {
        cx.debug_bounds("peek-read-on").is_some()
    });
    click("peek-read-on", cx);
    until(cx, "why not", |cx| {
        cx.debug_bounds("peek-cut").is_some() && cx.debug_bounds("peek-read-on").is_none()
    });
}
