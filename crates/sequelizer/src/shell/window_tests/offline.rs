//! Opening a saved connection: its window opens only once its server
//! answers, and what is saved there can be reached without it.

use std::net::TcpListener;

use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle};
use sequelizer_engine::question::Asks;
use sequelizer_engine::{AiAccess, TlsMode};
use sequelizer_store::{ConnectionSettings, Joining, NewQuestion, PasswordFrom, Scope};

use super::{click, until};
use crate::connect::Ask;
use crate::db::server_tests::target;
use crate::frame::Frame;
use crate::io::Io;
use crate::local::Local;
use crate::shell::{Link, Shell};
use crate::windows::{self, Then};

/// The app with one saved connection, at `port`, that asks for its
/// password each time; and with a question and a snippet saved there
/// where `work`. Its Connections window is opening it, to show `then`.
fn opening(
    port: u16,
    work: bool,
    then: Then,
    cx: &TestAppContext,
) -> (WindowHandle<Frame>, &'static mut VisualTestContext) {
    cx.executor().allow_parking();
    let place = target();
    let local = Local::start(None).unwrap();
    let saving = local.ask(move |store| {
        let environment = store.environments().unwrap().first().unwrap().id;
        let id = store
            .save_connection(
                None,
                &ConnectionSettings {
                    name: "shop",
                    engine: sequelizer_engine::Engine::Postgres,
                    host: "127.0.0.1",
                    port,
                    database: "postgres",
                    user: &place.user,
                    tls: TlsMode::Off,
                    environment,
                    ai_access: AiAccess::SuggestOnly,
                    way: None,
                    joining: Joining::New("shop"),
                    replica: false,
                    password: &PasswordFrom::Ask,
                    lake: None,
                    keys: None,
                    file: None,
                },
            )
            .unwrap();
        if work {
            let here = Scope {
                connection: "shop",
                database: "postgres",
            };
            store.save_sql(here, "Refunds", "SELECT 1").unwrap();
            let group = store.connections().unwrap().first().unwrap().group.id;
            let team = Scope {
                connection: &sequelizer_store::database_key(group),
                database: "",
            };
            let new = NewQuestion {
                name: "How many".into(),
                asks: Asks {
                    sql: "SELECT 42 AS answer".into(),
                    ..Asks::default()
                },
                ..NewQuestion::default()
            };
            store.save_question(team, &new).unwrap();
        }
        id
    });
    let id = crate::db::server_tests::wait(saving).unwrap();
    cx.update(|cx| {
        cx.set_global(Io::start().unwrap());
        cx.set_global(local);
        crate::ai_switch::start(cx);
        windows::start(cx);
        windows::show_launcher(Ask::Open(id, then), cx);
    });
    let window = cx.windows().first().unwrap().downcast::<Frame>().unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    (window, cx)
}

fn shell(window: WindowHandle<Frame>, cx: &VisualTestContext) -> Option<Entity<Shell>> {
    cx.read(|cx| window.read(cx).unwrap().shell().cloned())
}

/// A port nothing listens on.
fn nobody() -> u16 {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    taken.local_addr().unwrap().port()
}

fn carried() -> Then {
    Then::Write {
        sql: "SELECT 7".into(),
        from: None,
    }
}

#[gpui::test]
fn a_database_that_is_down_is_said_on_its_card_and_its_work_opens_without_it(cx: &TestAppContext) {
    let (window, cx) = opening(nobody(), true, carried(), cx);
    until(cx, "it says so", |cx| {
        cx.debug_bounds("saved-down").is_some()
    });
    assert!(shell(window, cx).is_none(), "no empty workspace");
    assert!(
        cx.debug_bounds("saved-password").is_none(),
        "a password would not help"
    );

    until(cx, "what is saved there", |cx| {
        cx.debug_bounds("open-offline").is_some()
    });
    click("open-offline", cx);
    until(cx, "its window", |cx| shell(window, cx).is_some());
    assert_eq!(cx.windows().len(), 1, "the same window");
    let shell = shell(window, cx).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("offline-bar").is_some());
    shell.read_with(cx, |s, cx| {
        assert!(matches!(s.link, Link::Offline { why: None, .. }));
        let sql = s.active_tab().unwrap().editor.read(cx).text().to_owned();
        assert_eq!(sql, "SELECT 7", "what it was opened for");
    });

    // The question is there, and says it isn't read yet.
    let questions = shell.read_with(cx, |s, _| Entity::clone(&s.questions.view));
    until(cx, "the questions", |cx| {
        questions.read_with(cx, |q, _| q.all().len() == 1)
    });
    let id = questions.read_with(cx, |q, _| q.all()[0].id);
    shell.update_in(cx, |s, window, cx| s.show_question(id, window, cx));
    until(cx, "why it isn't answered", |cx| {
        questions.read_with(cx, |q, _| q.waits_for_connection())
    });
    assert!(cx.debug_bounds("offline-bar").is_some(), "on every section");

    // One asked of the assistant waits too, and isn't lost.
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert!(assistant.update(cx, |a, cx| a.ask("How many orders?", cx)));
    assistant.read_with(cx, |a, _| {
        assert_eq!(a.queued(), Some("How many orders?"));
    });
    assistant.update(cx, crate::shell::assistant::Assistant::unqueue);

    // Its server is up now, elsewhere: Connect asks for the password only
    // because the server does, and the question is then answered.
    let up = target().port;
    shell.update(cx, |s, _| s.saved.as_mut().unwrap().port = up);
    click("offline-connect", cx);
    until(cx, "the password", |cx| {
        shell.read_with(cx, |s, _| s.asked.is_some())
    });
    shell.update(cx, |s, cx| {
        let (field, _) = s.asked.as_ref().unwrap();
        field.update(cx, |field, cx| field.set_text("sqz", cx));
    });
    cx.run_until_parked();
    click("offline-connect", cx);
    until(cx, "connected", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("offline-bar").is_none());
    until(cx, "the answer", |cx| {
        questions.read_with(cx, |q, _| q.is_answered())
    });
}

#[gpui::test]
fn nothing_saved_there_means_nothing_to_open_without_it(cx: &TestAppContext) {
    let (_, cx) = opening(nobody(), false, Then::AsLeft, cx);
    until(cx, "it says so", |cx| {
        cx.debug_bounds("saved-down").is_some()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("open-offline").is_none());
}

#[gpui::test]
fn its_window_opens_once_the_password_is_right(cx: &TestAppContext) {
    let (window, cx) = opening(target().port, false, carried(), cx);
    // Turned on in this connection's window another day.
    let kept = cx.update(|_, cx| {
        cx.global::<Local>().ask(|store| {
            let id = store.connections().unwrap().first().unwrap().id;
            store.set_setting(&format!("describe.new:{id}"), "1")
        })
    });
    crate::db::server_tests::wait(kept).unwrap().unwrap();
    let home = cx.read(|cx| window.read(cx).unwrap().home().clone());
    until(cx, "the password is asked for", |cx| {
        cx.debug_bounds("saved-password").is_some()
    });
    assert!(cx.debug_bounds("saved-down").is_none(), "said once");
    let types = |text: &str, cx: &mut VisualTestContext| {
        home.update(cx, |home, cx| home.type_password(text, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("saved-password").is_some(), "it stays");
        click("connect-saved", cx);
    };
    types("not it", cx);
    until(cx, "it is turned down", |cx| {
        home.read_with(cx, |home, _| home.password_refused())
    });
    assert!(shell(window, cx).is_none());

    types("sqz", cx);
    until(cx, "its window", |cx| shell(window, cx).is_some());
    assert_eq!(cx.windows().len(), 1, "Connections became it");
    let shell = shell(window, cx).unwrap();
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(s.link.connection().is_some());
        let sql = s.active_tab().unwrap().editor.read(cx).text().to_owned();
        assert_eq!(sql, "SELECT 7", "held until it opened");
        assert!(s.moving.since.is_some(), "its card says for how long");
    });
    until(cx, "what was turned on there is on", |cx| {
        shell.read_with(cx, |s, cx| s.changed.read(cx).by_itself)
    });
    assert!(cx.debug_bounds("offline-bar").is_none());
}

#[gpui::test]
fn a_slow_connection_can_be_cancelled(cx: &TestAppContext) {
    // It takes the connection and never says a word.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let (window, cx) = opening(port, true, carried(), cx);
    let home = cx.read(|cx| window.read(cx).unwrap().home().clone());
    until(cx, "it is connecting", |cx| {
        home.read_with(cx, |home, _| home.busy())
            && cx.debug_bounds("connect-saved").is_some()
            && home.read_with(cx, |home, _| home.connecting())
    });
    click("connect-saved", cx);
    home.read_with(cx, |home, _| assert!(!home.in_use()));
    assert!(shell(window, cx).is_none());
    drop(silent);
}

/// Settings opens over the window it is asked for in, from everything
/// that asks: a press and a key both happen inside the window they change,
/// which can only be done once they are over.
#[gpui::test]
fn settings_opens_from_the_rail_a_key_and_set_up_ai(cx: &TestAppContext) {
    let (window, cx) = opening(target().port, false, Then::AsLeft, cx);
    cx.update(|_, cx| {
        crate::bind_app(cx);
        crate::frame::bind_keys(cx);
    });
    let home = cx.read(|cx| window.read(cx).unwrap().home().clone());
    until(cx, "the password is asked for", |cx| {
        cx.debug_bounds("saved-password").is_some()
    });
    home.update(cx, |home, cx| home.type_password("sqz", cx));
    cx.run_until_parked();
    click("connect-saved", cx);
    until(cx, "its window", |cx| shell(window, cx).is_some());
    let in_settings = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("settings-general").is_some()
    };
    let back = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("escape");
        assert!(!in_settings(cx), "gone back");
    };
    assert!(!in_settings(cx));

    click("rail-settings", cx);
    assert!(in_settings(cx), "from the rail");
    back(cx);
    cx.simulate_keystrokes("cmd-,");
    assert!(in_settings(cx), "from its key");
    back(cx);

    cx.dispatch_action(crate::shell::ShowConverse);
    until(cx, "Converse says nobody answers", |cx| {
        cx.debug_bounds("ai-set-up").is_some()
    });
    click("ai-set-up", cx);
    assert!(in_settings(cx), "from Set up AI");
}

/// Quit in the Dock's menu, or logging out: the system asks, and the app
/// stays until the person has said what may be lost.
#[gpui::test]
fn the_system_quits_it_only_once_nothing_is_lost_unasked(cx: &TestAppContext) {
    let (window, cx) = opening(target().port, false, Then::AsLeft, cx);
    let may_quit = |cx: &mut VisualTestContext| {
        // From outside any window, as the system asks.
        let may = TestAppContext::update(cx, windows::may_quit);
        cx.run_until_parked();
        may
    };
    assert!(may_quit(cx), "nothing is open");
    let home = cx.read(|cx| window.read(cx).unwrap().home().clone());
    until(cx, "the password is asked for", |cx| {
        cx.debug_bounds("saved-password").is_some()
    });
    home.update(cx, |home, cx| home.type_password("sqz", cx));
    cx.run_until_parked();
    click("connect-saved", cx);
    until(cx, "its window", |cx| shell(window, cx).is_some());
    let shell = shell(window, cx).unwrap();
    assert!(may_quit(cx), "nothing would be lost");

    super::closing::begin(&shell, cx);
    assert!(!may_quit(cx));
    // Asked again meanwhile, it isn't asked about twice.
    assert!(!may_quit(cx));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert!(!may_quit(cx), "asked anew");
    cx.simulate_prompt_answer("Roll Back and Quit");
    cx.run_until_parked();
    assert!(may_quit(cx), "agreed to");
}

/// Something not kept in Sequelizer's own file is said, until it is read.
#[gpui::test]
fn what_could_not_be_kept_is_said(cx: &TestAppContext) {
    let (_, cx) = opening(1, false, Then::default(), cx);
    cx.update(|_, cx| crate::local::watch(cx));
    assert!(cx.debug_bounds("unkept").is_none());
    cx.update(|_, cx| {
        cx.global::<Local>().send(|store| {
            store.noted::<()>(Err(sequelizer_store::Error::NameTaken("shop".into())));
        });
    });
    until(cx, "it to be said", |cx| {
        cx.debug_bounds("unkept").is_some()
    });
    click("unkept-read", cx);
    assert!(cx.debug_bounds("unkept").is_none());
}
