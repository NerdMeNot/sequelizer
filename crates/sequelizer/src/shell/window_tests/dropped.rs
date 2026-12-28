//! A connection that goes away for a while: tried until it is back, at
//! once when something is asked of it, and noticed where it says nothing.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::ObjectKind;

use super::{Shell, target, until};
use crate::db::{Credentials, Password};
use crate::io::Io;
use crate::local::Local;
use crate::windows::Opening;

/// The network between the window and the test server.
struct Network {
    port: u16,
    down: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<Held>>>,
}

/// One side of a connection through it, and whether it says nothing more.
struct Held(TcpStream, Arc<AtomicBool>);

impl Network {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let down = Arc::new(AtomicBool::new(false));
        let open = Arc::new(Mutex::new(Vec::new()));
        let (is_down, held) = (Arc::clone(&down), Arc::clone(&open));
        let to = target();
        std::thread::spawn(move || {
            for came in listener.incoming() {
                let Ok(near) = came else { return };
                if is_down.load(Ordering::SeqCst) {
                    continue; // closed at once
                }
                let far = TcpStream::connect((&*to.host, to.port)).unwrap();
                let silent = Arc::new(AtomicBool::new(false));
                for (from, into) in [(&near, &far), (&far, &near)] {
                    let from = from.try_clone().unwrap();
                    let into = into.try_clone().unwrap();
                    let silent = Arc::clone(&silent);
                    std::thread::spawn(move || pass(from, into, &silent));
                }
                let mut held = held.lock().unwrap();
                held.push(Held(near, Arc::clone(&silent)));
                held.push(Held(far, silent));
            }
        });
        Self { port, down, open }
    }

    /// Every connection ends, and none is taken.
    fn cut(&self) {
        self.down.store(true, Ordering::SeqCst);
        for Held(stream, _) in self.open.lock().unwrap().drain(..) {
            stream.shutdown(Shutdown::Both).ok();
        }
    }

    fn mend(&self) {
        self.down.store(false, Ordering::SeqCst);
    }

    /// The connections there are stay open and carry nothing; new ones work.
    fn silence(&self) {
        for Held(_, silent) in &*self.open.lock().unwrap() {
            silent.store(true, Ordering::SeqCst);
        }
    }
}

/// Carries what is said, until either side ends.
fn pass(mut from: TcpStream, mut into: TcpStream, silent: &AtomicBool) {
    let mut said = vec![0; 16 * 1024];
    while let Ok(length @ 1..) = from.read(&mut said) {
        if !silent.load(Ordering::SeqCst) && into.write_all(&said[..length]).is_err() {
            break;
        }
    }
    into.shutdown(Shutdown::Both).ok();
}

fn window<'a>(
    network: &Network,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let mut target = target();
    target.host = "127.0.0.1".into();
    target.port = network.port;
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.connection().is_some())
    });
    (shell, cx)
}

/// Types `sql` into a new tab and runs it; the tab's place.
fn run(sql: &str, shell: &Entity<Shell>, cx: &mut VisualTestContext) -> usize {
    shell.update_in(cx, |shell, window, cx| {
        shell.new_tab(sql, window, cx);
        let index = shell.tabs.len() - 1;
        let tab = &shell.tabs[index];
        let (number, editor) = (tab.number, Entity::clone(&tab.editor));
        shell.run(number, &editor, std::slice::from_ref(&(0..sql.len())), cx);
        index
    })
}

fn rows(index: usize, shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<u64> {
    shell.read_with(cx, |s, cx| {
        let grid = s.tabs.get(index)?.grid(0)?;
        grid.read(cx).row_count()
    })
}

fn tries(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<u32> {
    shell.read_with(cx, |s, _| s.reconnecting())
}

/// Away far longer than a few tries take, it is still tried. A query run
/// meanwhile tries at once and runs when it is back.
#[gpui::test]
fn a_long_outage_ends_by_itself_and_the_query_runs(cx: &mut TestAppContext) {
    let network = Network::start();
    let (shell, cx) = window(&network, cx);
    network.cut();
    until(cx, "the drop said", |cx| tries(&shell, cx).is_some());
    until(cx, "many tries", |cx| {
        cx.executor().advance_clock(Duration::from_secs(5));
        tries(&shell, cx) > Some(8)
    });
    let index = run("SELECT generate_series(1, 3)", &shell, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("lost-bar").is_some());
    assert_eq!(rows(index, &shell, cx), None);
    // Run can still be pressed: the bar that says so doesn't cover it.
    let (bar, run) = (cx.debug_bounds("lost-bar"), cx.debug_bounds("run"));
    assert!(run.unwrap().right() <= bar.unwrap().left());
    network.mend();
    until(cx, "its rows", |cx| rows(index, &shell, cx) == Some(3));
    assert_eq!(tries(&shell, cx), None);
}

/// A table opened while the connection is away is read once it is back.
#[gpui::test]
fn a_table_opened_meanwhile_is_read_when_it_is_back(cx: &mut TestAppContext) {
    let network = Network::start();
    let (shell, cx) = window(&network, cx);
    network.cut();
    until(cx, "the drop said", |cx| tries(&shell, cx).is_some());
    shell.update_in(cx, |shell, window, cx| {
        shell.open_object(
            "pg_catalog",
            "pg_class",
            ObjectKind::Table,
            true,
            false,
            window,
            cx,
        );
    });
    network.mend();
    until(cx, "the table", |cx| {
        shell.read_with(cx, |s, cx| {
            let view = s.tabs.last().and_then(|tab| tab.object.as_ref()?.table());
            s.reconnecting().is_none() && view.is_some_and(|view| view.read(cx).table().is_some())
        })
    });
}

/// What was typed over since Run was pressed isn't run.
#[gpui::test]
fn a_query_changed_while_it_waited_is_not_run(cx: &mut TestAppContext) {
    let network = Network::start();
    let (shell, cx) = window(&network, cx);
    network.cut();
    until(cx, "the drop said", |cx| tries(&shell, cx).is_some());
    let index = run("SELECT generate_series(1, 3)", &shell, cx);
    shell.update(cx, |shell, cx| {
        let editor = Entity::clone(&shell.tabs[index].editor);
        editor.update(cx, |editor, cx| editor.replace_all("SELECT 1", cx));
    });
    network.mend();
    until(cx, "the connection back", |cx| tries(&shell, cx).is_none());
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(rows(index, &shell, cx), None);
}

/// After a sleep the server is asked for first: there, the query runs at
/// once; silent, the connection is got back and then it runs.
#[gpui::test]
fn a_query_after_a_sleep_does_not_hang_on_a_dead_connection(cx: &mut TestAppContext) {
    let network = Network::start();
    let (shell, cx) = window(&network, cx);
    shell.update(cx, |shell, _| shell.moving.slept());
    let index = run("SELECT generate_series(1, 3)", &shell, cx);
    until(cx, "its rows", |cx| rows(index, &shell, cx) == Some(3));
    assert_eq!(tries(&shell, cx), None);

    until(cx, "nothing running", |cx| {
        shell.read_with(cx, |s, _| s.quiet().is_some())
    });
    network.silence();
    shell.update(cx, |shell, _| shell.moving.slept());
    let index = run("SELECT generate_series(1, 4)", &shell, cx);
    until(cx, "its rows, on another connection", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        rows(index, &shell, cx) == Some(4)
    });
    assert_eq!(tries(&shell, cx), None);
}
