//! Monitor in a whole work window: whoever others wait on is found, the
//! SQL that ends it opened and run by the person, and what came of it
//! told; and a login that sees only its own.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::Surface;
use sequelizer_engine::result::{Cell, Outcome};

use super::{click, open, shop_converse, target, until};
use crate::db::server_tests::wait;
use crate::db::{Connection, Credentials, Password};
use crate::io::Io;
use crate::local::Local;
use crate::shell::{Link, Shell};
use crate::windows::Opening;

/// A session that changed a row and left its transaction open, and one
/// that waits on it.
fn stuck(name: &'static str, cx: &mut VisualTestContext) -> (Connection, i32) {
    cx.update(|_, cx| {
        let holder = open(cx.global::<Io>(), name);
        let Ok(Outcome::Rows(read)) = wait(holder.run("SELECT pg_backend_pid()", 1)) else {
            panic!("the session says its id");
        };
        let Some(Cell::Text { text, .. }) = read.first.cell(0, 0) else {
            panic!("an id");
        };
        let pid = text.parse().unwrap();
        for sql in [
            "SET application_name = 'returns-worker'",
            "BEGIN",
            "UPDATE sales.refunds SET id = id",
        ] {
            wait(holder.run(sql, 1)).unwrap();
        }
        (holder, pid)
    })
}

/// Waits on the holder in a thread of its own, until it goes on.
fn waits(name: &'static str, cx: &mut VisualTestContext) -> std::thread::JoinHandle<bool> {
    let waiter = cx.update(|_, cx| open(cx.global::<Io>(), name));
    std::thread::spawn(move || wait(waiter.run("UPDATE sales.refunds SET id = id", 1)).is_ok())
}

fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Surface {
    shell.read_with(cx, |shell, _| shell.surface)
}

#[gpui::test]
fn whoever_holds_others_up_is_found_and_ended_by_the_person(cx: &mut TestAppContext) {
    let name = "sqz_window_monitor";
    let (shell, sent, cx) = shop_converse(name, cx);
    let (_holder, pid) = stuck(name, cx);
    let waiter = waits(name, cx);

    click("rail-monitor", cx);
    let view = shell.read_with(cx, |s, _| Entity::clone(&s.monitor.view));
    until(cx, "the wait", |cx| {
        cx.debug_bounds("monitor-wait").is_some()
    });
    click("monitor-sessions", cx);
    view.update(cx, |view, cx| view.dev_take("pick", "", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("monitor-side").is_some());
    click("monitor-now", cx);

    // The question is typed for the person, not sent.
    click("monitor-why", cx);
    assert_eq!(shown(&shell, cx), Surface::Converse);
    let typed = shell.read_with(cx, |s, cx| s.assistant.read(cx).composed(cx));
    assert!(
        typed.starts_with(&format!("Session {pid} (returns-worker) is idle")),
        "{typed}"
    );
    assert!(!typed.contains("UPDATE"), "never what it runs: {typed}");
    assert!(sent.lock().unwrap().is_empty());

    click("rail-monitor", cx);
    until(cx, "the way to end it", |cx| {
        cx.debug_bounds("monitor-end").is_some()
    });
    click("monitor-end", cx);
    assert_eq!(shown(&shell, cx), Surface::Work);
    let sql = shell.read_with(cx, |s, cx| {
        s.active_tab().unwrap().editor.read(cx).text().to_owned()
    });
    assert!(
        sql.ends_with(&format!("SELECT pg_terminate_backend({pid});")),
        "{sql}"
    );
    assert!(cx.debug_bounds("came-from").is_some());
    assert!(!waiter.is_finished(), "nothing ran by itself");

    click("run", cx);
    until(cx, "what came of it", |cx| {
        view.read_with(cx, |view, _| !view.looks_after())
            && cx.debug_bounds("monitor-ended").is_some()
    });
    assert!(waiter.join().unwrap(), "whoever waited went on");
    let gone = view.read_with(cx, |view, _| {
        view.now().unwrap().activity.session(pid).is_none()
    });
    assert!(gone);

    click("look-at-monitor", cx);
    until(cx, "that it is over", |cx| {
        cx.debug_bounds("monitor-over").is_some()
    });
    assert!(cx.debug_bounds("monitor-wait").is_none());
    // The dot speaks for the whole server, where other tests keep each
    // other waiting for a moment too.
    until(cx, "the dot to go", |cx| {
        cx.debug_bounds("rail-trouble").is_none()
    });
}

#[gpui::test]
fn it_reads_only_while_somebody_looks(cx: &mut TestAppContext) {
    let (shell, _, cx) = shop_converse("sqz_window_monitor_rest", cx);
    let view = shell.read_with(cx, |s, _| Entity::clone(&s.monitor.view));
    assert!(
        view.read_with(cx, |view, _| view.now().is_none()),
        "not opened, not read"
    );
    click("rail-monitor", cx);
    until(cx, "a read", |cx| {
        view.read_with(cx, |view, _| view.now().is_some())
    });
    assert!(view.read_with(cx, |view, _| view.is_live()));
    click("rail-query", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(90));
    cx.run_until_parked();
    until(cx, "the session let go", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        view.read_with(cx, |view, _| !view.is_live())
    });
    // Paused, it stays as it was; opened again it goes on.
    click("rail-monitor", cx);
    assert!(view.read_with(cx, |view, _| view.is_live()));
    click("monitor-pause", cx);
    until(cx, "it to rest", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        view.read_with(cx, |view, _| !view.is_live())
    });
    click("monitor-pause", cx);
    assert!(view.read_with(cx, |view, _| view.is_live()));
}

/// A wait on a table an answer has just read is said under it, with the
/// way to Monitor and to the SQL that ends it; from both, back to the
/// conversation.
#[gpui::test]
fn a_wait_on_a_table_just_read_is_noticed(cx: &mut TestAppContext) {
    let name = "sqz_window_noticed";
    let (shell, _sent, cx) = shop_converse(name, cx);
    let (_holder, pid) = stuck(name, cx);
    let waiter = waits(name, cx);
    let look = cx.update(|_, cx| open(cx.global::<Io>(), name));
    until(cx, "the wait", |_| {
        wait(look.now()).unwrap().activity.waiting() == 1
    });

    super::asks(&shell, "SELECT count(*) FROM sales.refunds", cx);
    // Noticed as the rows land; the answer over it grows until it is whole.
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "what was noticed, and the answer", |cx| {
        cx.debug_bounds("noticed-end").is_some() && !assistant.read_with(cx, |a, _| a.busy())
    });
    click("noticed-see", cx);
    assert_eq!(shown(&shell, cx), Surface::Monitor);
    until(cx, "the way back", |cx| {
        cx.debug_bounds("came-back").is_some()
    });
    click("came-back", cx);
    assert_eq!(shown(&shell, cx), Surface::Converse);

    click("noticed-end", cx);
    let sql = shell.read_with(cx, |shell, cx| {
        let tab = shell.active_tab().unwrap();
        assert!(tab.came.is_some() && tab.ends.is_some());
        tab.editor.read(cx).text().to_owned()
    });
    assert!(
        sql.ends_with(&format!("SELECT pg_terminate_backend({pid});")),
        "{sql}"
    );
    // Only opened: they still wait, until it is let go.
    assert_eq!(wait(look.now()).unwrap().activity.waiting(), 1);
    wait(look.run(&format!("SELECT pg_terminate_backend({pid})"), 1)).unwrap();
    assert!(waiter.join().unwrap());
}

/// The rail is whole from the start: a window that couldn't connect has
/// Monitor on it, which doesn't claim to be reading.
#[gpui::test]
fn monitor_is_there_before_the_server_answers(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
    });
    let mut nowhere = target();
    nowhere.database = "sqz_not_there".into();
    let opening = Opening::Connect {
        target: Box::new(nowhere),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "it refused", |cx| {
        shell.read_with(cx, |s, _| matches!(s.link, Link::Offline { .. }))
    });
    // Converse joins the rail once its switch is read, over Monitor.
    until(cx, "the AI switch", |cx| cx.read(crate::ai_switch::in_app));
    cx.run_until_parked();
    click("rail-monitor", cx);
    assert_eq!(shown(&shell, cx), Surface::Monitor);
    let said = shell.read_with(cx, |s, cx| s.monitor.view.read(cx).how_new());
    assert_eq!(
        said,
        "What the server is doing shows here once it connects."
    );
}
