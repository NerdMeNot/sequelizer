//! A whole work window on a real server: `SEQUELIZER_PG_PORT=5517 cargo
//! test -p sequelizer --features server-tests`.

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_store::Scope;

mod closing;
mod converse;
mod dashboards;
mod diagram;
mod dropped;
mod file;
mod kept;
mod lake;
mod long_values;
mod monitor;
mod moving;
mod mysql;
mod narrow;
mod offline;
mod optimise;
mod questions;
mod reader;
mod reshape;
mod switching;
mod tier;
mod why;
mod words;

use super::sections::Section;
use super::{ObjectTab, Shell, ShowDatabase};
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

/// How many tabs are the database's own page, and whether the active one
/// is.
fn own_pages(shell: &Entity<Shell>, cx: &VisualTestContext) -> (usize, bool) {
    shell.read_with(cx, |shell, _| {
        let is = |i: usize| {
            shell
                .tabs
                .get(i)
                .and_then(|t| t.object.as_ref())
                .is_some_and(ObjectTab::is_arrived)
        };
        (
            (0..shell.tabs.len()).filter(|&i| is(i)).count(),
            is(shell.active),
        )
    })
}

#[gpui::test]
fn the_databases_page_opens_from_its_menu_once_and_what_changed_is_noted(cx: &mut TestAppContext) {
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
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });

    let mut target = target();
    target.database = DATABASE.into();
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    // A window not saved starts on a query; the explorer is in Explorer.
    click("rail-explorer", cx);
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
        if cx.debug_bounds("database-page").is_none() {
            click("scope-database", cx);
        }
        cx.debug_bounds("database-page").is_some()
    });
    click("database-page", cx);
    assert_eq!(own_pages(&shell, cx), (1, true));

    // Asked again (View › Database, ⌘K): the same tab, not another.
    let tabs = shell.read_with(cx, |s, _| s.tabs.len());
    cx.dispatch_action(ShowDatabase);
    cx.run_until_parked();
    assert_eq!(own_pages(&shell, cx), (1, true));
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs);

    // The catalog read on connecting was compared with the one seeded,
    // whichever finished first.
    until(cx, "the changes", |cx| {
        shell.read_with(cx, |s, cx| {
            s.changed.read(cx).unseen_words().as_deref() == Some("2 changes")
        })
    });

    cx.update(|window, _| window.remove_window());
    drop(shell);
    wait(admin.run(
        &format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        1,
    ))
    .unwrap();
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
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let opening = Opening::Connect {
        target: Box::new(target()),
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
        assistant.unread_tables();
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
        assert_eq!(*settings, Some(Page::Add(None)));
    });

    assistant.update(cx, |assistant, cx| {
        assistant.unread_tables();
        assistant.ask("Which table is biggest?", cx);
        assistant.unqueue(cx);
        assistant.set_catalog(std::sync::Arc::default(), cx);
    });
    cx.run_until_parked();
    assistant.read_with(cx, |assistant, _| {
        assert_eq!(
            assistant.asked_count(),
            1,
            "a question taken back isn't asked, and the one before stays"
        );
    });
}

/// A drafted write on a real server: Approve plans it and says what it
/// changes; on production, Run it waits for the database's name; a write
/// whose rows moved since its trial is refused and nothing is kept.
#[gpui::test]
fn a_drafted_write_is_planned_named_on_production_and_held_to_its_trial(cx: &mut TestAppContext) {
    use super::assistant::writes::WriteStage;
    use sequelizer_engine::AiAccess;
    use sequelizer_store::Environment;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let setup = open(&io, &target().database);
    wait(setup.run(
        "DROP TABLE IF EXISTS public.sqz_app_drafted; \
         CREATE TABLE public.sqz_app_drafted (id int PRIMARY KEY, status text NOT NULL); \
         INSERT INTO public.sqz_app_drafted VALUES (1, 'paid'), (2, 'paid')",
        1,
    ))
    .unwrap();
    let status = |setup: &Connection| {
        let rows = wait(setup.run(
            "SELECT string_agg(status, ',' ORDER BY id) FROM public.sqz_app_drafted",
            1,
        ))
        .unwrap();
        format!("{rows:?}")
    };
    let (shell, cx) = work_window(cx, io);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let answer = |sql: &str| format!("Run this:\n\n```sql\n{sql}\n```\n");
    let part_of = |answer: &str| {
        sequelizer_context::parts(answer)
            .iter()
            .position(|part| matches!(part, sequelizer_context::Part::Sql(_)))
            .unwrap()
    };
    let stage = |cx: &mut VisualTestContext, part| {
        assistant.read_with(cx, |a, _| a.write_stage(0, part).cloned())
    };

    // Production (an unsaved connection's environment): no trial.
    let update = "UPDATE public.sqz_app_drafted SET status = 'refunded' WHERE id = 1";
    let shown = answer(update);
    let part = part_of(&shown);
    assistant.update(cx, |a, cx| a.show_answer(&shown, AiAccess::DraftWrites, cx));
    assistant.update(cx, |a, cx| a.approve(0, part, update, cx));
    until(cx, "the plan", |cx| {
        matches!(stage(cx, part), Some(WriteStage::Confirm { .. }))
    });
    let Some(WriteStage::Confirm { said, tried: None }) = stage(cx, part) else {
        unreachable!()
    };
    assert!(
        said.starts_with("Updates public.sqz_app_drafted: about"),
        "{said}"
    );
    // Not yet: the database's name isn't typed.
    assistant.update(cx, |a, cx| a.run_write(0, part, update, true, cx));
    assert!(matches!(stage(cx, part), Some(WriteStage::Confirm { .. })));
    assert!(status(&setup).contains("paid,paid"));
    let name = assistant.read_with(cx, |a, _| a.place().unwrap().database.to_string());
    assistant.update(cx, |a, cx| {
        let field = a.confirm_field().cloned().unwrap();
        field.update(cx, |field, cx| field.set_text(&name, cx));
    });
    assistant.update(cx, |a, cx| a.run_write(0, part, update, true, cx));
    until(cx, "the run", |cx| {
        matches!(stage(cx, part), Some(WriteStage::Ran { rows: 1 }))
    });
    assert!(status(&setup).contains("refunded,paid"));

    // Development: tried on one row, then a second matches; the run is
    // refused and nothing is kept.
    assistant.update(cx, |a, cx| {
        let mut place = a.place().cloned().unwrap();
        place.environment = Environment::starting("development");
        a.set_place(place, cx);
        // The same database, so what was said stays: a conversation anew.
        a.forget(cx);
    });
    let moving = "UPDATE public.sqz_app_drafted SET status = 'shipped' WHERE status = 'paid'";
    let shown = answer(moving);
    let part = part_of(&shown);
    assistant.update(cx, |a, cx| a.show_answer(&shown, AiAccess::DraftWrites, cx));
    assistant.update(cx, |a, cx| a.run_write(0, part, moving, false, cx));
    until(cx, "the trial", |cx| {
        matches!(stage(cx, part), Some(WriteStage::Tried { rows: 1 }))
    });
    wait(setup.run(
        "UPDATE public.sqz_app_drafted SET status = 'paid' WHERE id = 1",
        1,
    ))
    .unwrap();
    assistant.update(cx, |a, cx| a.approve(0, part, moving, cx));
    until(cx, "the plan", |cx| {
        matches!(stage(cx, part), Some(WriteStage::Confirm { .. }))
    });
    assistant.update(cx, |a, cx| a.run_write(0, part, moving, true, cx));
    until(cx, "the refusal", |cx| {
        matches!(stage(cx, part), Some(WriteStage::Failed(_)))
    });
    let Some(WriteStage::Failed(why)) = stage(cx, part) else {
        unreachable!()
    };
    assert!(why.contains("would now change 2 rows, not the 1"), "{why}");
    assert!(status(&setup).contains("paid,paid"));
    wait(setup.run("DROP TABLE public.sqz_app_drafted", 1)).unwrap();
}

/// A work window on the test server's database, connected, with its own
/// store.
fn work_window(cx: &mut TestAppContext, io: Io) -> (Entity<Shell>, &mut VisualTestContext) {
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let opening = Opening::Connect {
        target: Box::new(target()),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    // The window reads its connection's rules again once the AI switches
    // are read: a test that sets rules of its own must come after.
    until(cx, "the AI switches", |cx| {
        cx.read(crate::ai_switch::in_app)
    });
    cx.run_until_parked();
    (shell, cx)
}

/// Stop while an answer is written: the turn says it stopped, the next
/// question starts a new conversation, and a question typed meanwhile is
/// asked at once.
#[gpui::test]
fn stop_ends_the_answer_and_asks_the_question_waiting(cx: &mut TestAppContext) {
    use super::assistant::State;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let (shell, cx) = work_window(cx, io);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    assistant.update(cx, |a, cx| a.answer_never("Count the orders slowly", cx));
    // Asked while the first is answered: it waits.
    assistant.update(cx, |a, cx| assert!(a.ask("Which table is biggest?", cx)));
    assistant.read_with(cx, |a, _| {
        assert!(a.busy());
        assert_eq!(a.asked_count(), 1);
        assert_eq!(a.queued(), Some("Which table is biggest?"));
    });

    assistant.update(cx, super::assistant::Assistant::stop);
    assistant.read_with(cx, |a, _| {
        let Some(State::Stopped(said)) = a.turn_state(0) else {
            panic!("the first turn stopped: {:?}", a.turn_state(0));
        };
        assert!(
            said.contains("next question starts a new conversation"),
            "{said}"
        );
        assert_eq!(a.asked_count(), 2, "the waiting question is asked");
        assert_eq!(a.queued(), None);
    });
    // With no model set up, the second says so; Stop is gone with it.
    until(cx, "the second to end", |cx| {
        assistant.read_with(cx, |a, _| {
            matches!(a.last_state(), Some(State::Failed { .. }))
        })
    });
    assistant.read_with(cx, |a, _| assert!(!a.busy()));
    // Stop with nothing being answered changes nothing.
    assistant.update(cx, super::assistant::Assistant::stop);
    assistant.read_with(cx, |a, _| {
        assert!(matches!(a.last_state(), Some(State::Failed { .. })));
    });
}

/// A work window with its tables read, showing Converse from the rail.
fn converse_window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, cx) = work_window(cx, Io::start().unwrap());
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    until(cx, "Converse", |cx| {
        cx.debug_bounds("rail-converse").is_some()
    });
    click("rail-converse", cx);
    shell.read_with(cx, |s, _| assert!(s.converse_shown()));
    (shell, cx)
}

/// A question sent while an answer's query runs waits for its rows. It
/// was asked at once, and the rows went to the new question's turn while
/// the first said "Running…" for good.
#[gpui::test]
fn a_question_sent_while_a_query_runs_waits_for_it(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    let (shell, cx) = converse_window(cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |a, cx| {
        a.show_answer("Refunds a week.", AiAccess::Read, cx);
        a.run_never(cx);
        assert!(a.ask("What were the reasons?", cx));
    });
    assistant.read_with(cx, |a, _| {
        assert_eq!(a.asked_count(), 1);
        assert_eq!(a.queued(), Some("What were the reasons?"));
    });
    // Stopping the run asks it.
    assistant.update(cx, super::assistant::Assistant::stop);
    assistant.read_with(cx, |a, _| {
        assert_eq!(a.asked_count(), 2);
        assert_eq!(a.queued(), None);
    });
}

/// A read in an answer waits for the person, once or for the rest of the
/// conversation, and doesn't run once denied; with reads set to run it
/// asks nothing, and turned off while one waits, allowing it is too late.
#[gpui::test]
fn a_read_in_an_answer_waits_for_the_person(cx: &mut TestAppContext) {
    use super::assistant::{Assistant, Decision};
    use sequelizer_engine::{AiAccess, Running};

    let (shell, cx) = converse_window(cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |a, cx| a.show_answer("Looking.", AiAccess::Read, cx));
    let ask = |cx: &mut VisualTestContext| {
        let said = assistant.update(cx, |_, cx| Assistant::may_read(cx));
        cx.run_until_parked();
        said
    };
    for (decision, may) in [
        (Decision::Deny, false),
        (Decision::Once, true),
        (Decision::Thread, true),
    ] {
        let said = ask(cx);
        assert_eq!(said.get(), None);
        assistant.update(cx, |a, cx| a.decide(decision, cx));
        cx.run_until_parked();
        assert_eq!(said.get(), Some((may, true)));
    }
    // Allowed for the conversation: it waits no more.
    assert_eq!(ask(cx).get(), Some((true, true)));

    // A new conversation asks again.
    assistant.update(cx, |a, cx| {
        a.forget(cx);
        a.show_answer("Looking.", AiAccess::Read, cx);
    });
    let said = ask(cx);
    assert_eq!(said.get(), None);
    assistant.update(cx, |a, cx| {
        a.set_running(Running::ByYou);
        a.decide(Decision::Once, cx);
    });
    cx.run_until_parked();
    assert_eq!(said.get().map(|(may, _)| may), Some(false));

    assistant.update(cx, |a, _| a.set_running(Running::Reads));
    assert_eq!(ask(cx).get(), Some((true, false)));
}

/// Converse on a saved production connection, with a model set up that is
/// never asked, and its controls.
fn production_converse(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    Entity<super::assistant::controls::Controls>,
    &mut VisualTestContext,
) {
    use sequelizer_engine::Protection;

    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let local = Local::start(None).unwrap();
    let mut saved = saved_to(&local, "postgres");
    let id = saved.id;
    saved = wait(local.ask(move |store| {
        let environments = store.environments().unwrap();
        let production = environments
            .iter()
            .find(|e| e.protection == Protection::Protected)
            .unwrap();
        store.move_connection(id, production.id).unwrap();
        // A provider at an address nothing listens on: it is never asked.
        let check = sequelizer_store::Check {
            at: std::time::SystemTime::now(),
            model: "none".into(),
            reply: "ok".into(),
            elapsed: Duration::from_millis(1),
            cost_usd: None,
        };
        store
            .keep_ai_provider(
                "lmstudio",
                sequelizer_store::KeyFrom::None,
                Some("http://127.0.0.1:1"),
                &check,
            )
            .unwrap();
        store.set_ai_job_model("answers", "lmstudio/none").unwrap();
        store.connections().unwrap().pop().unwrap()
    }))
    .unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        crate::field::bind_keys(cx);
    });
    let opening = Opening::Connect {
        target: Box::new(target()),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "postgres".into(),
        saved: Some(saved),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    until(cx, "Converse", |cx| {
        cx.debug_bounds("rail-converse").is_some()
    });
    click("rail-converse", cx);
    until(cx, "the question box", |cx| {
        cx.debug_bounds("converse-reach").is_some()
    });
    let controls = shell.read_with(cx, |s, cx| {
        Entity::clone(s.converse.view.read(cx).controls())
    });
    (shell, controls, cx)
}

/// Letting the AI run reads on production waits for the database's name;
/// once typed it is kept, audited, and in force in the conversation, and
/// going back asks nothing.
#[gpui::test]
fn letting_the_ai_read_production_waits_for_its_name(cx: &mut TestAppContext) {
    use sequelizer_engine::Running;

    let (shell, controls, cx) = production_converse(cx);
    let running = |cx: &VisualTestContext| controls.read_with(cx, |c, _| c.running());
    click("converse-reach", cx);
    until(cx, "the controls", |cx| {
        cx.debug_bounds("controls-running-2").is_some()
    });
    assert_eq!(running(cx), (Some(Running::ByYou), false));

    click("controls-running-2", cx);
    assert_eq!(running(cx), (Some(Running::ByYou), true));
    cx.simulate_input("postgre");
    click("controls-allow", cx);
    assert_eq!(running(cx), (Some(Running::ByYou), true));
    cx.simulate_input("s");
    click("controls-allow", cx);
    until(cx, "the change", |cx| {
        running(cx) == (Some(Running::Reads), false)
    });
    // The window's own copy, which other screens read.
    shell.read_with(cx, |s, _| {
        assert_eq!(
            s.saved.as_ref().unwrap().ai_access,
            sequelizer_engine::AiAccess::Read
        );
    });
    click("controls-running-0", cx);
    until(cx, "it back", |cx| {
        running(cx) == (Some(Running::ByYou), false)
    });
    // Pressed again, its button closes it; esc does too.
    click("converse-reach", cx);
    assert!(cx.debug_bounds("controls-running-0").is_none());
    click("converse-reach", cx);
    until(cx, "the controls again", |cx| {
        cx.debug_bounds("controls-running-0").is_some()
    });
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("controls-running-0").is_none());
    let audited = cx.update(|_, cx| {
        cx.global::<Local>().ask(|store| {
            store
                .audit_log(
                    Scope {
                        connection: "postgres",
                        database: "postgres",
                    },
                    10,
                )
                .unwrap()
                .len()
        })
    });
    assert_eq!(wait(audited), Some(2));
}

/// Converse: leaving a conversation while it is answered keeps what was
/// said and gives the waiting question back; it can be opened again; and
/// it is still there after looking at a query.
#[gpui::test]
fn a_conversation_left_half_way_is_kept_and_opened_again(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    let (shell, cx) = converse_window(cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |a, cx| {
        a.show_answer("Most orders are", AiAccess::Read, cx);
        a.write_never(cx);
        assert!(a.ask("And last week?", cx));
    });
    click("conversation-new", cx);
    assistant.read_with(cx, |a, cx| {
        assert!(!a.busy());
        assert_eq!(a.asked_count(), 0);
        assert_eq!(a.queued(), None);
        assert_eq!(a.composed(cx), "And last week?");
    });
    until(cx, "the conversation left to be listed", |cx| {
        cx.debug_bounds("conversation-0").is_some()
    });
    // Its answer was written to disk after it was left: the new
    // conversation isn't joined to it.
    assistant.read_with(cx, |a, _| assert_eq!(a.thread(), None));

    click("conversation-0", cx);
    until(cx, "the conversation opened again", |cx| {
        assistant.read_with(cx, |a, _| a.asked_count() == 1)
    });
    assistant.read_with(cx, |a, _| assert!(a.thread().is_some()));

    cx.dispatch_action(super::ShowQuery);
    cx.dispatch_action(super::ShowConverse);
    cx.run_until_parked();
    assistant.read_with(cx, |a, _| assert_eq!(a.asked_count(), 1));
}

/// A table added to a question is said with it.
#[gpui::test]
fn a_table_added_goes_with_the_question(cx: &mut TestAppContext) {
    let (shell, cx) = converse_window(cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let asked =
        |cx: &VisualTestContext| assistant.read_with(cx, |a, _| a.about("How many a week?"));
    assert_eq!(asked(cx), "How many a week?");
    shell.update_in(cx, |shell, window, cx| {
        let view = Entity::clone(&shell.converse.view);
        view.update(cx, |view, cx| view.attach("billing.refunds", window, cx));
    });
    assert_eq!(asked(cx), "How many a week? (about billing.refunds)");
}

/// A table's name typed wrong: the right one is a press away, with no AI,
/// and runs once the person says so.
#[gpui::test]
fn a_name_typed_wrong_is_put_right_without_ai(cx: &mut TestAppContext) {
    let (shell, _, cx) = shop_converse("sqz_window_meant", cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.new_tab("\n\nSELECT * FROM sales.refundz LIMIT 1", window, cx);
    });
    let text = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.editor.read(cx).text().to_owned()
        })
    };
    let failed = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.running.is_none() && tab.shown().read(cx).error_message().is_some()
        })
    };
    click("run", cx);
    until(cx, "the error", |cx| {
        failed(cx) && cx.debug_bounds("use-name").is_some()
    });
    click("use-name", cx);
    assert_eq!(text(cx), "\n\nSELECT * FROM sales.refunds LIMIT 1");
    cx.run_until_parked();
    assert!(cx.debug_bounds("use-name").is_none(), "pressed once");
    click("run", cx);
    until(cx, "it to run", |cx| {
        !failed(cx) && shell.read_with(cx, |s, _| s.active_tab().unwrap().running.is_none())
    });
}

/// There is no chat beside the tabs: ⌘I opens Converse, and a failed
/// statement's Explain this error asks there, its query with it.
#[gpui::test]
fn an_error_is_explained_in_converse(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_explain_error", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    shell.update_in(cx, |shell, window, cx| {
        shell.new_tab("SELECT no_such_column FROM sales.refunds", window, cx);
    });
    cx.dispatch_action(super::ShowConverse);
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.converse_shown()));
    cx.simulate_keystrokes("cmd-[");
    shell.read_with(cx, |s, _| assert!(!s.converse_shown()));

    click("run", cx);
    until(cx, "the error", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.running.is_none() && tab.shown().read(cx).error_message().is_some()
        })
    });
    shell.update_in(cx, Shell::explain_error);
    shell.read_with(cx, |s, _| assert!(s.converse_shown()));
    until(cx, "an answer", |cx| {
        assistant.read_with(cx, |a, _| a.asked_count() == 1 && !a.busy())
    });
    let sent = sent.lock().unwrap().join("\n");
    assert!(sent.contains("Explain this error"), "{sent}");
    assert!(sent.contains("SELECT no_such_column FROM sales.refunds"));
}

/// A connection the server ends: the window says so at once, gets it
/// back by itself, and keeps its tab and the SQL typed in it.
#[gpui::test]
fn a_dropped_connection_comes_back_by_itself_with_the_tabs_kept(cx: &mut TestAppContext) {
    const DROPPED: &str = "sqz_window_reconnect";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {DROPPED} WITH (FORCE)"),
        format!("CREATE DATABASE {DROPPED}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let local = Local::start(None).unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let mut target = target();
    target.database = DROPPED.into();
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: "dev".into(),
        saved: None,
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    let typed = "SELECT 42 AS kept";
    shell.update(cx, |shell, cx| {
        let editor = shell.tabs.first().map(|tab| Entity::clone(&tab.editor));
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| editor.replace_all(typed, cx));
        }
    });
    let tabs = shell.read_with(cx, |s, _| s.tabs.len());

    // Every session on the database ends, as a restart or a timeout would.
    wait(admin.run(
        &format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
             WHERE datname = '{DROPPED}' AND pid <> pg_backend_pid()"
        ),
        1,
    ))
    .unwrap();
    until(cx, "the drop said", |cx| {
        shell.read_with(cx, |s, _| s.reconnecting().is_some())
    });
    // Said over an object's page without covering it.
    let query = shell.read_with(cx, |s, _| s.active);
    shell.update_in(cx, Shell::show_page);
    cx.run_until_parked();
    let bar = cx.debug_bounds("lost-bar").unwrap();
    let page = cx.debug_bounds("page-head").unwrap();
    assert!(bar.bottom() <= page.top(), "{bar:?} covers {page:?}");
    shell.update_in(cx, |s, window, cx| s.show_tab(query, window, cx));
    until(cx, "the connection back", |cx| {
        shell.read_with(cx, |s, _| {
            s.reconnecting().is_none() && s.connection().is_some()
        })
    });
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.tabs.len(), tabs + 1, "and the page opened since");
        let text = s
            .tabs
            .first()
            .map(|tab| tab.editor.read(cx).text().to_owned());
        assert_eq!(text.as_deref(), Some(typed));
        assert!(matches!(s.link, super::Link::Open { .. }));
    });
    // The connection back answers.
    let back = shell.read_with(cx, |s, _| s.connection().cloned()).unwrap();
    assert!(wait(back.run("SELECT 1", 1)).is_ok());

    cx.update(|window, _| window.remove_window());
    drop(shell);
    drop(back);
    wait(admin.run(
        &format!("DROP DATABASE IF EXISTS {DROPPED} WITH (FORCE)"),
        1,
    ))
    .unwrap();
}

/// Saves a connection to `database` on the test server, in the first
/// environment, and reads it back.
fn saved_to(local: &Local, database: &'static str) -> sequelizer_store::SavedConnection {
    use sequelizer_store::{ConnectionSettings, Joining, PasswordFrom};

    let to = target();
    wait(local.ask(move |store| {
        let environment = store.environments().unwrap().first().unwrap().id;
        let id = store
            .save_connection(
                None,
                &ConnectionSettings {
                    name: database,
                    engine: sequelizer_engine::Engine::Postgres,
                    host: &to.host,
                    port: to.port,
                    database,
                    user: &to.user,
                    tls: sequelizer_engine::TlsMode::Off,
                    environment,
                    ai_access: sequelizer_engine::AiAccess::SuggestOnly,
                    way: None,
                    joining: Joining::New(database),
                    replica: false,
                    password: &PasswordFrom::Ask,
                    lake: None,
                    keys: None,
                    file: None,
                },
            )
            .unwrap();
        let mut saved = store.connections().unwrap();
        saved.retain(|s| s.id == id);
        saved.pop().unwrap()
    }))
    .unwrap()
}

/// A saved connection opens on its database's own page. With no table in
/// it, the server's other databases are offered, and one pressed is what
/// the page and its tab then show; a table pressed opens; the offer to
/// describe it, once declined, stays declined.
#[gpui::test]
fn a_saved_connection_opens_on_its_databases_page(cx: &mut TestAppContext) {
    const EMPTY: &str = "sqz_window_page_empty";
    const FULL: &str = "sqz_window_page";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for database in [EMPTY, FULL] {
        for sql in [
            format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
            format!("CREATE DATABASE {database}"),
        ] {
            wait(admin.run(&sql, 1)).unwrap();
        }
    }
    let setup = open(&io, FULL);
    // Large enough to be among the first of the server's databases.
    wait(setup.run(
        "CREATE TABLE public.orders AS SELECT g AS id, repeat('x', 900) AS note \
         FROM generate_series(1, 60000) g",
        1,
    ))
    .unwrap();
    drop(setup);
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, EMPTY);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let mut target = target();
    target.database = EMPTY.into();
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: EMPTY.into(),
        saved: Some(saved),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    let title = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let tab = s.tabs.first().unwrap();
            assert!(tab.object.as_ref().is_some_and(ObjectTab::is_arrived));
            tab.title.clone().unwrap().to_string()
        })
    };
    // Named for what it is: a table is often called what its database is.
    assert_eq!(title(cx), "Overview");
    until(cx, "the server's other databases", |cx| {
        cx.debug_bounds("elsewhere-sqz_window_page").is_some()
    });
    click("elsewhere-sqz_window_page", cx);
    until(cx, "the other database's tables", |cx| {
        cx.debug_bounds("page-table-0").is_some() && cx.debug_bounds("page-not-now").is_some()
    });
    let other = shell.read_with(cx, |s, _| {
        s.link.connection().unwrap().database().to_owned()
    });
    assert_eq!(&*other, FULL);

    click("page-not-now", cx);
    let page = shell.read_with(cx, |s, _| match &s.tabs[0].object.as_ref().unwrap().view {
        super::Shown::Arrived(view) => Entity::clone(view),
        _ => unreachable!(),
    });
    shell.update(cx, |s, cx| {
        let connection = s.link.connection().unwrap();
        page.update(cx, |page, cx| page.load(connection, cx));
    });
    until(cx, "the page read again", |cx| {
        page.read_with(cx, |page, _| page.is_ready())
    });
    assert!(cx.debug_bounds("page-not-now").is_none());

    click("page-table-0", cx);
    shell.read_with(cx, |s, _| {
        assert!(
            s.active_tab()
                .unwrap()
                .object
                .as_ref()
                .unwrap()
                .table()
                .is_some()
        );
        assert_eq!(s.tabs.len(), 2);
    });
    cx.update(|window, _| window.remove_window());
    drop((shell, page));
    for database in [EMPTY, FULL] {
        wait(admin.run(
            &format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
            1,
        ))
        .unwrap();
    }
}

/// Far too many tables to list are said by schema, and a schema pressed
/// lists its tables beside, the list shown again if it was hidden.
#[gpui::test]
fn many_tables_are_said_by_schema(cx: &mut TestAppContext) {
    const MANY: &str = "sqz_window_many";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {MANY} WITH (FORCE)"),
        format!("CREATE DATABASE {MANY}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, MANY);
    for sql in [
        "CREATE SCHEMA small",
        "CREATE TABLE small.lonely AS SELECT 1 AS id",
        "DO $$ BEGIN FOR i IN 1..500 LOOP
           EXECUTE format('CREATE TABLE public.t%s (id int)', i);
         END LOOP; END $$",
    ] {
        wait(setup.run(sql, 1)).unwrap();
    }
    drop(setup);
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, MANY);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    until(cx, "the schemas", |cx| {
        cx.debug_bounds("page-schema-1").is_some()
    });
    assert!(cx.debug_bounds("page-table-7").is_some());
    assert!(cx.debug_bounds("page-table-8").is_none(), "eight, no more");
    until(cx, "the list", |cx| {
        shell.read_with(cx, |s, cx| s.explorer.read(cx).is_listed())
    });
    shell.update(cx, |s, cx| {
        s.list_open = false;
        s.explorer.update(cx, |explorer, cx| {
            explorer.look_for("t49", cx);
        });
        cx.notify();
    });
    cx.run_until_parked();
    // Never read, the larger is first: the one table with a row in it.
    click("page-schema-0", cx);
    shell.read_with(cx, |s, cx| {
        assert!(s.list_open);
        assert_eq!(s.explorer.read(cx).shown(), ["small.lonely"]);
    });
    close(shell, cx);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {MANY} WITH (FORCE)"), 1)).unwrap();
}

/// A file goes into an empty database from its own page: a new table made
/// from its columns, which then opens and is in the list.
#[gpui::test]
fn a_csv_starts_an_empty_database(cx: &mut TestAppContext) {
    use super::import::{ImportInto, counts, failure, mapped, records_of, reported};
    const BARE: &str = "sqz_window_import";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {BARE} WITH (FORCE)"),
        format!("CREATE DATABASE {BARE}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, BARE);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    until(cx, "the empty page", |cx| {
        cx.debug_bounds("page-import").is_some()
    });
    until(cx, "the list", |cx| {
        shell.read_with(cx, |s, cx| s.explorer.read(cx).is_listed())
    });
    let schema = shell.read_with(cx, |s, cx| s.explorer.read(cx).place_to_create());
    assert_eq!(&*schema, "public");
    let page = shell.read_with(cx, |s, _| Entity::clone(s.page().unwrap()));
    let path = std::env::temp_dir().join(format!("Spring Promos {}.csv", std::process::id()));
    std::fs::write(&path, "Code,Off,off\nSPRING,10,a\nEASTER,5,b\n").unwrap();
    page.update_in(cx, |page, window, cx| {
        let place = ImportInto {
            dialect: sequelizer_engine::Dialect::Postgres,
            schema,
            table: None,
            confirm: None,
        };
        page.read_import(path.clone(), place, window, cx);
    });
    let dialog = page.read_with(cx, |page, _| Entity::clone(page.importing().unwrap()));
    until(cx, "the file read", |cx| {
        dialog.read_with(cx, |d, _| mapped(d))
    });
    assert!(
        cx.debug_bounds("import-existing").is_none(),
        "there is no table to choose"
    );
    // Its first line is a row if a person says so, and names again.
    for (choice, records) in [("import-first-line-1", 3), ("import-first-line-0", 2)] {
        click(choice, cx);
        until(cx, "the file read as that", |cx| {
            dialog.read_with(cx, |d, _| records_of(d) == Some(records))
        });
    }
    for button in ["import-check", "import-go"] {
        click(button, cx);
        until(cx, "an answer", |cx| {
            dialog.read_with(cx, |d, _| reported(d))
        });
        let (counts, failed) = dialog.read_with(cx, |d, _| (counts(d), failure(d)));
        assert_eq!(counts, Some((2, 0, 0)), "{failed:?}");
    }
    std::fs::remove_file(&path).unwrap();
    click("import-close", cx);
    let made = format!("spring_promos_{}", std::process::id());
    until(cx, "the new table listed", |cx| {
        shell.read_with(cx, |s, cx| {
            s.explorer.read(cx).shown() == [format!("public.{made}")]
        })
    });
    shell.read_with(cx, |s, _| {
        let tab = s.active_tab().unwrap();
        assert!(tab.object.as_ref().unwrap().table().is_some());
    });
    close(shell, cx);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {BARE} WITH (FORCE)"), 1)).unwrap();
}

/// Opens `saved`'s workspace, as a window of its own.
fn reopen<'a>(
    saved: &sequelizer_store::SavedConnection,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let mut target = target();
    target.database = saved.database.clone();
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: saved.name.clone(),
        saved: Some(saved.clone()),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the connection and the tabs kept", |cx| {
        shell.read_with(cx, |s, _| {
            s.link.connection().is_some()
                && matches!(s.keeping, super::left_off::Keeping::On { .. })
        })
    });
    (shell, cx)
}

/// Closes the window as its close button does. Whatever still holds the
/// workspace then (a read in flight; here, a handle never dropped) must
/// not matter to the next window.
fn close(shell: Entity<Shell>, cx: &mut VisualTestContext) {
    let closes = shell.update_in(cx, |s, window, cx| {
        s.may_close(crate::frame::Closing::Window, window, cx)
    });
    assert!(closes);
    cx.update(|window, _| window.remove_window());
    std::mem::forget(shell);
    cx.run_until_parked();
}

/// The same table stood in two tabs: opened again beside itself, and then
/// brought back twice by the next window.
#[gpui::test]
fn a_table_has_one_tab(cx: &mut TestAppContext) {
    use sequelizer_store::{KeptTab, LeftOff};
    cx.executor().allow_parking();
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, "postgres");
    let table = sequelizer_engine::ObjectKind::Table;
    let kept = |name: &str| KeptTab::Object {
        schema: "pg_catalog".into(),
        name: name.into(),
        kind: table,
    };
    let left = LeftOff {
        tabs: vec![kept("pg_class"), kept("pg_type"), kept("pg_class")],
        active: 2,
    };
    let id = saved.id;
    wait(local.ask(move |store| store.keep_tabs(id, &left)))
        .unwrap()
        .unwrap();
    cx.update(|cx| {
        cx.set_global(Io::start().unwrap());
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    let titles = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let titles = s.tabs.iter().filter_map(|tab| tab.title.clone());
            (titles.collect::<Vec<_>>(), s.active)
        })
    };
    let two = vec!["pg_class".into(), "pg_type".into()];
    assert_eq!(
        titles(cx),
        (two.clone(), 0),
        "and the one in front stays so"
    );
    // One waiting to be read is found too, and by every way in.
    for (keep, beside) in [(true, true), (true, false), (false, false)] {
        shell.update_in(cx, |s, window, cx| {
            s.open_object("pg_catalog", "pg_type", table, keep, beside, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(titles(cx), (two.clone(), 1));
        shell.update_in(cx, |s, window, cx| {
            s.open_object("pg_catalog", "pg_class", table, keep, beside, window, cx);
        });
        assert_eq!(titles(cx), (two.clone(), 0));
    }
    close(shell, cx);
}

/// Which section the window is in follows the tab in front: pressing one
/// goes back to its tab seen last, its strip and ⌃⇥ keep to its own tabs,
/// and closing a table stays among tables.
#[gpui::test]
fn a_section_goes_back_to_its_own_tab(cx: &mut TestAppContext) {
    const ITS: &str = "sqz_window_sections";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {ITS} WITH (FORCE)"),
        format!("CREATE DATABASE {ITS}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, ITS);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    let front = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            (s.section(), s.active_tab().map_or(0, |tab| tab.number))
        })
    };
    assert_eq!(front(cx), (Section::Explorer, 1));
    let table = sequelizer_engine::ObjectKind::Table;
    shell.update_in(cx, |s, window, cx| {
        s.open_object("public", "orders", table, true, true, window, cx);
        s.open_object("public", "refunds", table, true, true, window, cx);
        s.new_tab("SELECT 1", window, cx);
        s.new_tab("SELECT 2", window, cx);
        s.show_tab(3, window, cx);
    });
    assert_eq!(front(cx), (Section::Query, 4));
    click("rail-explorer", cx);
    assert_eq!(front(cx), (Section::Explorer, 3));
    cx.dispatch_action(super::NextTab);
    assert_eq!(
        front(cx),
        (Section::Explorer, 1),
        "round to the first table"
    );
    cx.dispatch_action(super::PreviousTab);
    cx.dispatch_action(super::CloseTab);
    assert_eq!(front(cx), (Section::Explorer, 2));
    click("rail-query", cx);
    assert_eq!(front(cx), (Section::Query, 4), "the query seen last");
    click("query-lists-1", cx);
    assert!(shell.read_with(cx, |s, _| s.history_shown()));
    // Pressed again, the section hides its list.
    click("rail-query", cx);
    assert!(!shell.read_with(cx, |s, _| s.history_shown()));
    // The number keys go to the sections in the rail's order, from wherever
    // the last one left the keyboard, and pressed again stay there.
    for (key, section) in [
        ("cmd-4", Section::Dashboards),
        ("cmd-5", Section::Questions),
        ("cmd-6", Section::Optimise),
        ("cmd-7", Section::Monitor),
        ("cmd-1", Section::Explorer),
        ("cmd-3", Section::Converse),
        ("cmd-3", Section::Converse),
        ("cmd-2", Section::Query),
    ] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(front(cx).0, section, "{key}");
    }
    let listed = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.list_open);
    let before = listed(cx);
    cx.simulate_keystrokes("cmd-2");
    assert_eq!(listed(cx), before, "a key never hides the list");
    close(shell, cx);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {ITS} WITH (FORCE)"), 1)).unwrap();
}

/// The catalog read again keeps the schema being looked at and shows what
/// is new; an object's menu opens a query about it, unrun.
#[gpui::test]
fn the_explorer_is_read_again_in_place(cx: &mut TestAppContext) {
    const ITS: &str = "sqz_window_again";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {ITS} WITH (FORCE)"),
        format!("CREATE DATABASE {ITS}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, ITS);
    wait(setup.run(
        "CREATE SCHEMA sales; CREATE TABLE sales.orders (id int); \
         CREATE TABLE public.one (id int)",
        1,
    ))
    .unwrap();
    let local = Local::start(None).unwrap();
    let saved = saved_to(&local, ITS);
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });
    let (shell, cx) = reopen(&saved, cx);
    let explorer = shell.read_with(cx, |s, _| Entity::clone(&s.explorer));
    until(cx, "the listing", |cx| {
        explorer.read_with(cx, |e, _| e.is_listed())
    });
    explorer.update(cx, |e, cx| e.show_schema("sales", cx));
    wait(setup.run("CREATE TABLE sales.refunds (id int)", 1)).unwrap();
    cx.run_until_parked();
    click("refresh-explorer", cx);
    until(cx, "the new table", |cx| {
        explorer.read_with(cx, |e, _| e.shown() == ["sales.orders", "sales.refunds"])
    });

    let row = cx.debug_bounds("object-refunds").unwrap().center();
    cx.simulate_mouse_down(row, gpui::MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row, gpui::MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    click("object-query", cx);
    shell.read_with(cx, |s, cx| {
        let tab = s.active_tab().unwrap();
        assert_eq!(
            tab.editor.read(cx).text(),
            "SELECT *\nFROM sales.refunds\nLIMIT 100"
        );
        assert!(tab.last.is_none(), "it waits to be run");
        assert_eq!(s.section(), Section::Query);
    });
    // Pressed while open, the title bar's menu closes.
    click("switch-connection", cx);
    assert!(cx.debug_bounds("places-all").is_some());
    click("switch-connection", cx);
    assert!(cx.debug_bounds("places-all").is_none());
    close(shell, cx);
    drop(setup);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {ITS} WITH (FORCE)"), 1)).unwrap();
}

/// A window opens with the tabs it was closed with: SQL unrun and where
/// the cursor was, a table read once looked at, SQL carried to a
/// protected environment still waiting for the name. Its last tab closed,
/// the next window starts on the page.
#[gpui::test]
fn a_window_opens_where_it_was_left(cx: &mut TestAppContext) {
    const LEFT: &str = "sqz_window_left";
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {LEFT} WITH (FORCE)"),
        format!("CREATE DATABASE {LEFT}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, LEFT);
    wait(setup.run("CREATE TABLE public.orders (id int PRIMARY KEY)", 1)).unwrap();
    drop(setup);
    let local = Local::start(None).unwrap();
    let mut saved = saved_to(&local, LEFT);
    saved.environment = sequelizer_store::Environment::starting("production").unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
    });

    let titles = |shell: &Entity<Shell>, cx: &VisualTestContext| -> Vec<(u32, Option<String>)> {
        shell.read_with(cx, |s, _| {
            s.tabs
                .iter()
                .map(|t| (t.number, t.title.as_ref().map(ToString::to_string)))
                .collect()
        })
    };
    let (shell, cx) = reopen(&saved, cx);
    assert_eq!(titles(&shell, cx), [(1, Some("Overview".to_owned()))]);
    // The dot: on the rail while something is wrong; turned off, it goes,
    // and stays off in the next window.
    until(cx, "whether it is watched", |cx| {
        shell.read_with(cx, |s, _| s.is_watched())
    });
    assert!(cx.debug_bounds("rail-trouble").is_none());
    shell.update(cx, Shell::show_trouble);
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-trouble").is_some());
    shell.update(cx, Shell::switch_watch);
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-trouble").is_none());
    shell.update_in(cx, |s, window, cx| {
        s.new_tab("SELECT 1;\nSELECT 2;", window, cx);
        let editor = Entity::clone(&s.active_tab().unwrap().editor);
        editor.update(cx, |editor, cx| editor.go_to(12, cx));
        let table = sequelizer_engine::ObjectKind::Table;
        s.open_object("public", "orders", table, true, true, window, cx);
        s.carry_in("DELETE FROM orders", "staging".into(), window, cx);
        // The page closed, the first query in front.
        s.close_tab(0, window, cx);
        s.show_tab(0, window, cx);
    });
    close(shell, cx);

    let (shell, cx) = reopen(&saved, cx);
    shell.read_with(cx, |s, cx| {
        assert!(!s.is_watched(), "turned off stays off");
        assert_eq!((s.tabs.len(), s.active), (3, 0));
        let query = &s.tabs[0];
        // The table and the page took no number from it.
        assert_eq!(query.name(), "Query 1");
        assert_eq!(s.tabs[2].name(), "Query 2");
        assert_eq!(query.editor.read(cx).text(), "SELECT 1;\nSELECT 2;");
        assert_eq!(query.editor.read(cx).cursor_offset(), 12);
        assert!(query.last.is_none(), "nothing runs by itself");
        assert!(s.tabs[1].object.is_none() && s.tabs[1].waiting.is_some());
        let carried = s.tabs[2].arrived.as_ref().unwrap();
        assert_eq!(carried.waits_for_name(), Some("staging"));
    });
    // Looked at: read now.
    shell.update_in(cx, |s, window, cx| s.show_tab(1, window, cx));
    until(cx, "the table", |cx| {
        shell.read_with(cx, |s, _| {
            s.tabs[1]
                .object
                .as_ref()
                .and_then(ObjectTab::table)
                .is_some()
        })
    });

    // Each tab closed on purpose, the last one with the window.
    for _ in 0..3 {
        shell.update_in(cx, |s, window, cx| s.close_tab(0, window, cx));
    }
    cx.update(|window, _| window.remove_window());
    std::mem::forget(shell);
    let (shell, cx) = reopen(&saved, cx);
    assert_eq!(titles(&shell, cx), [(1, Some("Overview".to_owned()))]);
    close(shell, cx);
    wait(admin.run(&format!("DROP DATABASE IF EXISTS {LEFT} WITH (FORCE)"), 1)).unwrap();
}

/// A query without a name has the lowest number none of the open ones has:
/// a closed one's is used again, and a table takes none. What finds a tab
/// is another number, which is never used again.
#[gpui::test]
fn query_numbers_are_used_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, cx) = work_window(cx, Io::start().unwrap());
    let names =
        |s: &Shell| -> Vec<String> { s.tabs.iter().map(|t| t.name().to_string()).collect() };
    shell.update_in(cx, |s, window, cx| {
        while s.tabs.len() < 3 {
            s.new_tab("", window, cx);
        }
        for tab in &mut s.tabs {
            tab.title = None;
        }
        for (tab, nth) in s.tabs.iter_mut().zip(1..) {
            tab.nth = nth;
        }
        let closed = s.tabs[1].number;
        s.close_tab(1, window, cx);
        s.new_tab("", window, cx);
        assert_eq!(names(s), ["Query 1", "Query 3", "Query 2"]);
        assert!(s.tabs.iter().all(|tab| tab.number != closed));
        // One given a name leaves its number to the next.
        s.tabs[0].title = Some("orders".into());
        s.new_tab("", window, cx);
        assert_eq!(names(s), ["orders", "Query 3", "Query 2", "Query 1"]);
    });
}

/// A query is called after the tables it read once it has run, unless a
/// person named it; two on the same ones are told apart, and what reads
/// none changes nothing.
#[gpui::test]
fn a_query_is_called_after_what_it_read(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, cx) = work_window(cx, Io::start().unwrap());
    // The server's own tables, once read, would take the place of these.
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    let run = |sql: &str, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let tab = s.active_tab().unwrap();
            let (number, editor) = (tab.number, Entity::clone(&tab.editor));
            editor.update(cx, |editor, cx| editor.replace_all(sql, cx));
            s.show_tab(s.active, window, cx);
            let ranges = sequelizer_sql::statements(s.source.dialect, sql);
            s.run(number, &editor, &ranges, cx);
        });
        until(cx, "the run", |cx| {
            shell.read_with(cx, |s, _| s.active_tab().unwrap().running.is_none())
        });
        shell.read_with(cx, |s, _| s.active_tab().unwrap().name().to_string())
    };
    shell.update_in(cx, |s, window, cx| {
        let known = |name| Table::new(Name::new("pg_catalog", name), vec![]);
        s.source.catalog =
            std::sync::Arc::new(Catalog::new(vec![known("pg_class"), known("pg_am")]));
        s.new_tab("", window, cx);
    });
    let first = shell.read_with(cx, |s, _| s.active_tab().unwrap().name().to_string());
    assert_eq!(run("SELECT 1", cx), first);
    // One the server refuses is called nothing.
    assert_eq!(run("SELECT nope FROM pg_catalog.pg_am", cx), first);
    assert_eq!(run("SELECT 1 FROM pg_catalog.pg_am", cx), "pg_am");
    assert_eq!(run("SELECT 1", cx), "pg_am");
    shell.update_in(cx, |s, window, cx| s.new_tab("", window, cx));
    let next = shell.read_with(cx, |s, _| s.active_tab().unwrap().name().to_string());
    assert_eq!(next, first, "its number is free again");
    assert_eq!(run("SELECT 1 FROM pg_catalog.pg_am", cx), "pg_am 2");
    assert_eq!(run("SELECT 2 FROM pg_catalog.pg_am", cx), "pg_am 2");
    assert_eq!(
        run(
            "SELECT 1; SELECT 1 FROM pg_catalog.pg_class c, pg_catalog.pg_am a LIMIT 1",
            cx
        ),
        "pg_class, pg_am"
    );
    // One that ran before the tables were read is called once they are.
    shell.update_in(cx, |s, window, cx| s.new_tab("", window, cx));
    let whole = assistant.update(cx, |a, _| a.unread_tables());
    assert_eq!(run("SELECT 1 FROM pg_catalog.pg_class LIMIT 1", cx), first);
    shell.update(cx, |s, cx| {
        s.assistant.update(cx, |a, cx| a.set_catalog(whole, cx));
        s.call_early_ones(cx);
        assert_eq!(s.active_tab().unwrap().name(), "pg_class");
        assert_eq!(s.ran_early.len(), 0);
    });
    shell.update(cx, |s, _| {
        let at = s.active;
        s.tabs[at].title = Some("Mine".into());
    });
    assert_eq!(run("SELECT 1 FROM pg_catalog.pg_class LIMIT 1", cx), "Mine");
}

/// A model on this Mac that answers what `reply` makes of each request's
/// text, and every text it was sent.
fn scripted_model(
    reply: impl Fn(&str) -> String + Send + 'static,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead as _, Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&sent);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let asked = String::from_utf8(body).unwrap();
            // `CALL <tool> <arguments as JSON>`: a tool asked for, not words.
            let said = reply(&asked);
            if let Some(why) = said.strip_prefix("FAIL ") {
                let body = format!("{{\"error\":{{\"message\":\"{why}\"}}}}");
                write!(
                    stream,
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                continue;
            }
            let call = said.strip_prefix("CALL ").and_then(|c| c.split_once(' '));
            let quoted = |text: &str| {
                let text = text.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{}\"", text.replace('\n', "\\n"))
            };
            let (delta, why) = match call {
                Some((tool, arguments)) => (
                    format!(
                        "\"content\":\"\",\"tool_calls\":[{{\"index\":0,\"id\":\"call-1\",\
                         \"type\":\"function\",\"function\":{{\"name\":\"{tool}\",\
                         \"arguments\":{}}}}}]",
                        quoted(arguments)
                    ),
                    "tool_calls",
                ),
                None => (format!("\"content\":{}", quoted(&said)), "stop"),
            };
            let streams = asked.contains("\"stream\":true");
            log.lock().unwrap().push(asked);
            if streams {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                     connection: close\r\n\r\n\
                     data: {{\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"created\":1,\
                     \"model\":\"none\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\
                     {delta}}},\"finish_reason\":\"{why}\"}}],\
                     \"usage\":{{\"prompt_tokens\":400,\"completion_tokens\":40,\
                     \"total_tokens\":440}}}}\n\ndata: [DONE]\n\n"
                )
                .unwrap();
                continue;
            }
            let body = format!(
                "{{\"id\":\"x\",\"object\":\"chat.completion\",\"created\":1,\"model\":\"none\",\
                 \"choices\":[{{\"index\":0,\"message\":{{\"role\":\"assistant\",\
                 {delta}}},\"finish_reason\":\"{why}\"}}],\
                 \"usage\":{{\"prompt_tokens\":400,\"completion_tokens\":40,\"total_tokens\":440}}}}"
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (address, sent)
}

/// What the scripted model writes of the shop below.
fn describes_the_shop(asked: &str) -> String {
    if asked.contains("How do refunds and orders relate?") {
        // Read first: it isn't for figures. Then answered.
        if asked.contains("careful data analyst") {
            "data: no".to_owned()
        } else {
            "Each refund is for one order.".to_owned()
        }
    } else if asked.contains("Work in what the person said") {
        if asked.contains("amount is in cents") {
            "tables:\n  - sales.refunds\n".to_owned()
        } else {
            "tables:\n  - sales.orders\n".to_owned()
        }
    } else if asked.contains("is for the courier") {
        "columns:\n  note: \"For the courier\"\n".to_owned()
    } else if asked.contains("careful data analyst") {
        answers_figures(asked)
    } else if asked.contains("Write this query another way") {
        "```sql\nSELECT customer, count(*) FROM sales.visits WHERE at >= '2026-03-01' \
         AND at < '2026-04-01' GROUP BY customer\n```"
            .to_owned()
    } else if asked.contains("Answer the question from these rows") {
        "They come to **220**.\nnext: How many orders are there?".to_owned()
    } else if asked.contains("only 9 is real") && asked.contains("Write the facts") {
        "leave_out:\n  - keep: \"status = 9\"\n    why: \"The rest are tests\"\n".to_owned()
    } else if asked.contains("amount is in cents") {
        "columns:\n  amount:\n    unit: cents\n  status:\n    means: \"How far it is\"\n".to_owned()
    } else if asked.contains("they shouldn't count") && asked.contains("Write the facts") {
        "leave_out:\n  - keep: \"status <> 9\"\n    why: \"They are tests\"\n".to_owned()
    } else if asked.contains("Describe the whole database") {
        "about:\n  - \"A web shop.\"\nschemas:\n  sales: \"Orders and refunds\"\nterms:\n  - name: \"Refunded\"\n    means: \"What was paid back\"\n    sql: \"sum(refunds.amount)\"\nquestions:\n  - table: sales.refunds\n    column: status\n    ask: \"Are refunds with status 9 real?\"\n    why: \"Nothing explains 9\"\n    answers:\n      - say: \"Tests, leave them out\"\n        keep: \"status <> 9\"\n      - say: \"Real, count them\"\n"
            .to_owned()
    } else if asked.contains("Write the facts about sales.refunds") {
        "row: \"One refund\"\ncolumns:\n  id: \"Its number\"\n  order_id: \"The order paid back\"\n  status:\n    means: \"How far it is\"\n    codes:\n      \"1\": \"asked\"\n      \"2\": \"paid\"\n  amount:\n    means: \"What was paid back\"\n    unit: cents\n    currency: EUR\n"
            .to_owned()
    } else {
        "row: \"One order\"\ncolumns:\n  id: \"Its number\"\n  note: \"Written by the AI\"\n"
            .to_owned()
    }
}

/// How the scripted model answers a question about the shop's figures:
/// sales are the refunds' amounts, taken as a guess.
fn answers_figures(asked: &str) -> String {
    if asked.contains("by carrier") && !asked.contains("does not exist") {
        "measure: sales | sales.refunds.amount | guess\nby: by carrier | sales.refunds.carrier\n\
         ```sql\nSELECT carrier, sum(amount) FROM sales.refunds GROUP BY 1\n```"
            .to_owned()
    } else if asked.contains("How much sales") && asked.contains("- Sales: ") {
        "measure: sales | term Sales\n\
         ```sql\nSELECT sum(sales.refunds.amount) AS sales FROM sales.refunds\n```"
            .to_owned()
    } else if asked.contains("How much sales") {
        "measure: sales | sales.refunds.amount | guess\n\
         ```sql\nSELECT sum(amount) AS sales FROM sales.refunds\n```"
            .to_owned()
    } else if asked.contains("Each order's share") {
        "measure: refunds | sales.refunds.amount\nby: by order | sales.refunds.order_id\nchart: share\n\
         ```sql\nSELECT 'Order ' || order_id AS name, amount FROM sales.refunds \
         WHERE order_id < 5\n```"
            .to_owned()
    } else if asked.contains("Refunds by order") {
        "measure: refunds | sales.refunds.amount\nby: by order | sales.refunds.order_id\n\
         ```sql\nSELECT 'Order ' || order_id AS name, amount FROM sales.refunds ORDER BY 2 DESC\n```"
            .to_owned()
    } else if asked.contains("from Norway") {
        "measure: orders | sales.orders\nfilter: from Norway | sales.orders.note = Norway\n\
         ```sql\nSELECT count(*) FROM sales.orders WHERE note = 'Norway'\n```"
            .to_owned()
    } else {
        "data: no\n".to_owned()
    }
}

/// A saved connection, on the first environment that isn't protected, to
/// a new database `name` holding a small shop; the AI may `access` it,
/// and the scripted model answers.
fn shop_window<'a>(
    name: &'static str,
    access: sequelizer_engine::AiAccess,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    &'a mut VisualTestContext,
) {
    shop_answered(name, access, describes_the_shop, cx)
}

/// [`shop_window`], where the model answers what `reply` says.
fn shop_answered<'a>(
    name: &'static str,
    access: sequelizer_engine::AiAccess,
    reply: impl Fn(&str) -> String + Send + 'static,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    &'a mut VisualTestContext,
) {
    cx.executor().allow_parking();
    let io = Io::start().unwrap();
    let admin = open(&io, "postgres");
    for sql in [
        format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
        format!("CREATE DATABASE {name}"),
    ] {
        wait(admin.run(&sql, 1)).unwrap();
    }
    let setup = open(&io, name);
    for sql in [
        "CREATE SCHEMA sales",
        "CREATE SCHEMA import",
        "CREATE TABLE import.files (id int, body text)",
        "CREATE TABLE sales.orders (id int PRIMARY KEY, note text)",
        "CREATE TABLE sales.refunds (id int PRIMARY KEY, order_id int REFERENCES sales.orders, \
         status int, amount numeric)",
        "INSERT INTO sales.orders SELECT g, 'marker-zq' FROM generate_series(1, 20) g",
        "INSERT INTO sales.refunds SELECT g, g, CASE WHEN g > 18 THEN 9 ELSE 1 + g % 2 END, \
         g + 0.5 FROM generate_series(1, 20) g",
        "ANALYZE",
    ] {
        wait(setup.run(sql, 1)).unwrap();
    }
    drop(setup);
    let (address, sent) = scripted_model(reply);
    let local = Local::start(None).unwrap();
    let id = saved_to(&local, name).id;
    let saved = wait(local.ask(move |store| {
        let environments = store.environments().unwrap();
        let open = environments.iter().find(|e| !e.is_protected()).unwrap();
        store.move_connection(id, open.id).unwrap();
        let audit = sequelizer_store::Audit {
            scope: Scope {
                connection: name,
                database: name,
            },
            actor: sequelizer_store::Actor::Person,
            surface: sequelizer_engine::Surface::Work,
            sql: "AI access",
            question: None,
            approved_by: None,
            outcome: "ok",
        };
        store.set_ai_access(id, access, &audit).unwrap();
        let check = sequelizer_store::Check {
            at: std::time::SystemTime::now(),
            model: "none".into(),
            reply: "ok".into(),
            elapsed: Duration::from_millis(1),
            cost_usd: None,
        };
        store
            .keep_ai_provider(
                "lmstudio",
                sequelizer_store::KeyFrom::None,
                Some(&address),
                &check,
            )
            .unwrap();
        store.set_ai_job_model("answers", "lmstudio/none").unwrap();
        store.connections().unwrap().pop().unwrap()
    }))
    .unwrap();
    cx.update(|cx| {
        cx.set_global(io);
        cx.set_global(local);
        crate::ai_switch::start(cx);
        crate::shell::bind_keys(cx);
        crate::field::bind_keys(cx);
    });
    let mut target = target();
    target.database = name.into();
    let opening = Opening::Connect {
        target: Box::new(target),
        credentials: Box::new(Credentials::password(Password::Given("sqz".into()))),
        label: name.into(),
        saved: Some(saved),
    };
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(opening, window, cx));
    until(cx, "the offer to describe it", |cx| {
        cx.debug_bounds("page-describe").is_some()
    });
    click("page-describe", cx);
    until(cx, "the setup, its tables read", |cx| {
        cx.debug_bounds("meaning-schema-1").is_some()
    });
    (shell, sent, cx)
}

/// What is kept about `table` of the saved database, and where each fact
/// came from.
fn kept(
    shell: &Entity<Shell>,
    table: &Name,
    cx: &VisualTestContext,
) -> (
    sequelizer_context::facts::Facts,
    sequelizer_context::atlas::Ledger,
) {
    let table = table.clone();
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let asking = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let key = sequelizer_store::database_key(group);
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let text = store.knowledge(scope, Some(&table)).unwrap();
            let facts =
                text.map_or_default(|k| sequelizer_context::facts::read_table(&k.text).unwrap());
            (facts, store.ledger(scope).unwrap())
        })
    });
    wait(asking).unwrap()
}

/// One press describes the database: each table is kept at once, its
/// facts checked against the data, raw files left alone; what only a
/// person knows is asked once, and the answer kept as theirs. Describing
/// it again writes over nothing a person said.
#[gpui::test]
fn the_ai_describes_a_whole_database_and_asks_only_what_it_cant_know(cx: &mut TestAppContext) {
    use sequelizer_context::atlas::Source;
    use sequelizer_engine::AiAccess;

    let (shell, sent, cx) = shop_window("sqz_window_meaning", AiAccess::Read, cx);
    click("meaning-start", cx);
    until(cx, "the description", |cx| {
        cx.debug_bounds("meaning-answer").is_some()
    });
    let refunds = Name::new("sales", "refunds");
    let (facts, ledger) = kept(&shell, &refunds, cx);
    let amount = facts.column("amount").unwrap();
    assert!(amount.means.is_some());
    assert_eq!(amount.unit, None, "20.5 isn't in cents");
    assert_eq!(facts.column("status").unwrap().codes.len(), 2);
    assert!(
        ledger
            .checks(&refunds, "code:status:1")
            .iter()
            .all(|c| c.ok)
    );
    assert_eq!(ledger.checks(&refunds, "code:status:1").len(), 1);
    assert_eq!(
        ledger.mark(&refunds, "means:status").unwrap().source,
        Source::Drafted
    );
    let files = kept(&shell, &Name::new("import", "files"), cx).0;
    assert!(files.is_empty());
    // The completion list says what a table holds.
    let row = facts.row.as_ref().unwrap().to_string();
    until(cx, "what a row is, beside the table's name", |cx| {
        shell.read_with(cx, |s, cx| {
            s.means(&refunds, cx).is_some_and(|means| *means == *row)
        })
    });
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 3, "two tables and the whole");
        assert!(sent.iter().any(|asked| asked.contains("marker-zq")));
        assert!(sent.last().unwrap().contains("status also holds 9"));
    }

    click("meaning-answer", cx);
    until(cx, "the question", |cx| {
        cx.debug_bounds("meaning-next").is_some()
    });
    click("meaning-next", cx);
    until(cx, "the answer kept", |cx| {
        !kept(&shell, &refunds, cx).0.leave_out.is_empty()
    });
    until(cx, "no question left", |cx| {
        cx.debug_bounds("meaning-answer").is_none()
    });
    let (facts, ledger) = kept(&shell, &refunds, cx);
    assert_eq!(&*facts.leave_out[0].keep, "status <> 9");
    assert_eq!(
        ledger
            .mark(&refunds, "leave-out:status <> 9")
            .unwrap()
            .source,
        Source::Told
    );

    click("page-describe-again", cx);
    until(cx, "the setup again", |cx| {
        cx.debug_bounds("meaning-start").is_some()
    });
    click("meaning-start", cx);
    until(cx, "described again", |cx| {
        sent.lock().unwrap().len() == 6 && cx.debug_bounds("page-describe-again").is_some()
    });
    let facts = kept(&shell, &refunds, cx).0;
    assert_eq!(facts.leave_out.len(), 1, "a person's answer outlives it");
    assert!(cx.debug_bounds("meaning-answer").is_none(), "asked once");
}

/// Where the AI may only suggest, a description is written from names
/// alone: no row is read, and none is sent.
#[gpui::test]
fn a_description_from_names_reads_and_sends_no_row(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_meaning_names";
    let (shell, sent, cx) = shop_window(NAME, AiAccess::SuggestOnly, cx);
    // Pressing it does nothing here.
    click("meaning-values", cx);
    click("meaning-start", cx);
    until(cx, "the description", |cx| {
        cx.debug_bounds("meaning-answer").is_some()
    });
    let facts = kept(&shell, &Name::new("sales", "refunds"), cx).0;
    assert!(facts.column("status").unwrap().means.is_some());
    assert!(!sent.lock().unwrap().iter().any(|s| s.contains("marker-zq")));
    let log = cx.read(|cx| {
        cx.global::<Local>().ask(|store| {
            store
                .audit_log(
                    Scope {
                        connection: NAME,
                        database: NAME,
                    },
                    50,
                )
                .unwrap()
        })
    });
    let read_by_ai = wait(log)
        .unwrap()
        .iter()
        .filter(|entry| entry.actor == sequelizer_store::Actor::Ai)
        .count();
    assert_eq!(read_by_ai, 0);
}

/// Stopped, a run keeps nothing more. What the person says is missing is
/// worked into the table it is about, as theirs, and describing the
/// database again leaves it.
#[gpui::test]
fn stop_ends_a_description_and_the_persons_words_outlive_the_next(cx: &mut TestAppContext) {
    use sequelizer_context::atlas::Source;
    use sequelizer_engine::AiAccess;

    let (shell, _sent, cx) = shop_window("sqz_window_meaning_told", AiAccess::SuggestOnly, cx);
    let orders = Name::new("sales", "orders");
    click("meaning-start", cx);
    click("meaning-stop", cx);
    until(cx, "the offer again", |cx| {
        cx.debug_bounds("page-describe").is_some()
    });
    assert!(kept(&shell, &orders, cx).0.is_empty());

    click("page-describe", cx);
    click("meaning-start", cx);
    until(cx, "the description", |cx| {
        cx.debug_bounds("meaning-telling").is_some()
    });
    let means = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        let facts = kept(shell, &orders, cx).0;
        facts
            .column("note")
            .unwrap()
            .means
            .as_ref()
            .unwrap()
            .as_str()
            .to_owned()
    };
    assert_eq!(means(&shell, cx), "Written by the AI");
    click("meaning-telling", cx);
    cx.simulate_input("The note is for the courier");
    cx.simulate_keystrokes("enter");
    // It changes a line that is there: seen first, kept on a press.
    until(cx, "the change to check", |cx| {
        cx.debug_bounds("meaning-check-keep").is_some()
    });
    assert_eq!(means(&shell, cx), "Written by the AI");
    click("meaning-check-keep", cx);
    until(cx, "the words worked in", |cx| {
        means(&shell, cx) == "For the courier"
    });
    let ledger = kept(&shell, &orders, cx).1;
    assert_eq!(
        ledger.mark(&orders, "means:note").unwrap().source,
        Source::Told
    );

    // Taken back from the card, then put back from History.
    until(cx, "what it changed", |cx| {
        cx.debug_bounds("meaning-told-undo").is_some()
    });
    click("meaning-told-undo", cx);
    until(cx, "the words taken back", |cx| {
        means(&shell, cx) == "Written by the AI"
    });
    let ledger = kept(&shell, &orders, cx).1;
    assert_eq!(
        ledger.mark(&orders, "means:note").unwrap().source,
        Source::Drafted,
        "the AI's line is the AI's again"
    );
    click("meaning-history", cx);
    until(cx, "History", |cx| {
        cx.debug_bounds("meaning-undo-newest").is_some()
    });
    click("meaning-undo-newest", cx);
    until(cx, "the words put back", |cx| {
        means(&shell, cx) == "For the courier"
    });
    click("meaning-past-close", cx);

    click("page-describe-again", cx);
    until(cx, "the setup again", |cx| {
        cx.debug_bounds("meaning-start").is_some()
    });
    click("meaning-start", cx);
    until(cx, "described again", |cx| {
        cx.debug_bounds("page-describe-again").is_some()
    });
    assert_eq!(means(&shell, cx), "For the courier");
}

/// A table's Meaning tab: the table described on its own, a line changed
/// by hand and kept as the person's, a wrong one said in place, why a
/// line is believed, and the box starting from it.
/// Nobody answers: where Describe it stands is the way to Settings, and
/// nothing is read or asked. Once someone does, it is Describe it again.
#[gpui::test]
fn a_table_says_ai_is_not_set_up_and_reads_nothing(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    let (shell, sent, cx) = shop_window("sqz_window_unset", AiAccess::Read, cx);
    let answers = |model: &'static str, cx: &mut VisualTestContext| {
        let choosing = cx.update(|_, cx| {
            cx.global::<Local>()
                .ask(move |store| store.set_ai_job_model("answers", model))
        });
        wait(choosing).unwrap().unwrap();
        let meaning = shell.read_with(cx, |s, _| Entity::clone(&s.meaning.as_ref().unwrap().view));
        meaning.update(cx, |m, cx| m.load(cx));
    };
    // A provider nobody here has set up.
    answers("hyperbolic/any", cx);
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_object(
                "sales",
                "refunds",
                sequelizer_engine::ObjectKind::Table,
                true,
                true,
                window,
                cx,
            );
        });
    });
    show_meaning(cx);
    until(cx, "the way to Settings", |cx| {
        cx.debug_bounds("ai-set-up").is_some()
    });
    assert!(cx.debug_bounds("table-describe").is_none());
    let read = cx.update(|_, cx| {
        cx.global::<Local>().ask(|store| {
            let scope = Scope {
                connection: "sqz_window_unset",
                database: "sqz_window_unset",
            };
            store.audit_log(scope, 50).unwrap()
        })
    });
    let ran = wait(read).unwrap();
    assert!(
        ran.iter().all(|e| e.actor != sequelizer_store::Actor::Ai),
        "no row was read: {ran:?}"
    );
    assert!(sent.lock().unwrap().is_empty(), "nothing asked");

    answers("lmstudio/none", cx);
    until(cx, "Describe it", |cx| {
        cx.debug_bounds("table-describe").is_some()
    });
    assert!(cx.debug_bounds("ai-set-up").is_none());
}

/// Described again, what the AI would change of a line that is there is
/// shown first, and nothing changes until it is kept.
#[gpui::test]
fn a_description_again_waits_to_be_checked(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    /// Other words for a table it is told is described already.
    fn reply(asked: &str) -> String {
        let said = describes_the_shop(asked);
        if asked.contains("The facts kept today") {
            said.replace("Written by the AI", "What the courier is told")
                .replace("What was paid back", "What the customer got back")
        } else {
            said
        }
    }
    let (shell, _, cx) = shop_answered("sqz_window_review", AiAccess::SuggestOnly, reply, cx);
    let means = |cx: &VisualTestContext| {
        let line = |table: &str, column: &str| {
            let facts = kept(&shell, &Name::new("sales", table), cx).0;
            facts
                .column(column)
                .unwrap()
                .means
                .as_ref()
                .unwrap()
                .to_string()
        };
        (line("orders", "note"), line("refunds", "amount"))
    };
    click("meaning-start", cx);
    until(cx, "the description", |cx| {
        cx.debug_bounds("page-describe-again").is_some()
    });
    let first = (
        "Written by the AI".to_owned(),
        "What was paid back".to_owned(),
    );
    assert_eq!(means(cx), first);
    click("page-describe-again", cx);
    until(cx, "the setup again", |cx| {
        cx.debug_bounds("meaning-start").is_some()
    });
    click("meaning-start", cx);
    until(cx, "the changes to check", |cx| {
        cx.debug_bounds("meaning-keep-all").is_some()
    });
    assert_eq!(means(cx), first, "nothing changes by itself");

    // The first is left, and offered again on Undo.
    click("meaning-leave-first", cx);
    until(cx, "the way back", |cx| {
        cx.debug_bounds("meaning-wait-again").is_some()
            && cx.debug_bounds("meaning-keep-all").is_none()
    });
    click("meaning-wait-again", cx);
    until(cx, "both again", |cx| {
        cx.debug_bounds("meaning-keep-all").is_some()
    });
    click("meaning-review-close", cx);
    until(cx, "the band on the page", |cx| {
        cx.debug_bounds("meaning-review").is_some()
    });
    click("meaning-review", cx);
    until(cx, "the changes", |cx| {
        cx.debug_bounds("meaning-keep-all").is_some()
    });
    click("meaning-keep-all", cx);
    until(cx, "both kept", |cx| {
        means(cx)
            == (
                "What the courier is told".to_owned(),
                "What the customer got back".to_owned(),
            )
    });
    until(cx, "nothing left", |cx| {
        cx.debug_bounds("meaning-keep-first").is_none()
    });
    close(shell, cx);
}

/// The question is read first, then answered: two requests, each counted
/// once against the month's limit.
#[gpui::test]
fn what_an_answer_costs_is_counted_once(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    let (shell, sent, cx) = shop_window("sqz_window_spend", AiAccess::Read, cx);
    let assistant = shell.read_with(cx, |shell, _| shell.assistant.clone());
    assistant.update(cx, |assistant, cx| {
        assistant.ask("How do refunds and orders relate?", cx);
        // From the first read on, which isn't the answer's own yet.
        assert!(assistant.busy() && assistant.is_timed());
    });
    until(cx, "the answer", |cx| {
        sent.lock().unwrap().len() == 2 && !assistant.read_with(cx, |a, _| a.busy())
    });
    assert!(
        !assistant.read_with(cx, |a, _| a.is_timed()),
        "and no longer"
    );
    let read = cx.update(|_, cx| {
        cx.global::<Local>()
            .ask(|store| store.ai_spend_since(std::time::UNIX_EPOCH).unwrap())
    });
    let spend = wait(read).unwrap();
    let tokens: u64 = spend.by_job.iter().map(|job| job.tokens_in).sum();
    assert_eq!(tokens, 800, "{spend:?}");
}

/// The AI wrote what counts as late as a rule on which flights count, and
/// every answer lost most of its rows.
#[gpui::test]
fn a_rule_that_leaves_most_rows_out_is_not_kept(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("Write the facts about sales.refunds") {
            "row: \"One refund\"\nleave_out:\n  - keep: \"status = 77\"\n    why: \"Late\"\n"
                .to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
    let (shell, _, cx) = shop_answered(
        "sqz_window_counted",
        sequelizer_engine::AiAccess::Read,
        reply,
        cx,
    );
    let refunds = Name::new("sales", "refunds");
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            let table = sequelizer_engine::ObjectKind::Table;
            shell.open_object("sales", "refunds", table, true, true, window, cx);
        });
    });
    show_meaning(cx);
    until(cx, "its lines", |cx| {
        cx.debug_bounds("table-describe").is_some()
    });
    click("table-describe", cx);
    until(cx, "the table described", |cx| {
        !kept(&shell, &refunds, cx).0.is_empty()
    });
    let facts = kept(&shell, &refunds, cx).0;
    assert!(facts.row.is_some() && facts.leave_out.is_empty());
}

#[gpui::test]
fn a_table_is_described_and_changed_on_its_meaning_tab(cx: &mut TestAppContext) {
    use sequelizer_context::atlas::Source;
    use sequelizer_engine::AiAccess;

    let (shell, sent, cx) = shop_window("sqz_window_meaning_table", AiAccess::Read, cx);
    let refunds = Name::new("sales", "refunds");
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_object(
                "sales",
                "refunds",
                sequelizer_engine::ObjectKind::Table,
                true,
                true,
                window,
                cx,
            );
        });
    });
    show_meaning(cx);
    until(cx, "a line for every column", |cx| {
        cx.debug_bounds("meaning-column-3").is_some()
    });
    assert!(cx.debug_bounds("meaning-mark-0").is_some());
    click("table-describe", cx);
    until(cx, "the table described", |cx| {
        !kept(&shell, &refunds, cx).0.is_empty()
    });
    assert_eq!(sent.lock().unwrap().len(), 1, "one table, one answer");
    assert!(kept(&shell, &Name::new("sales", "orders"), cx).0.is_empty());

    // The last line, by hand; a column that isn't there is said in place.
    until(cx, "the lines again", |cx| {
        cx.debug_bounds("meaning-column-3").is_some()
    });
    click("meaning-column-3", cx);
    until(cx, "the line's dialog", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Euros paid back");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("orders.nowhere");
    click("meaning-edit-keep", cx);
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("meaning-edit-keep").is_some(),
        "a wrong line stays open"
    );
    cx.simulate_keystrokes("cmd-a backspace");
    click("meaning-edit-keep", cx);
    until(cx, "the line kept", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_none()
    });
    let (facts, ledger) = kept(&shell, &refunds, cx);
    let amount = facts.column("amount").unwrap();
    assert_eq!(amount.means.as_ref().unwrap().as_str(), "Euros paid back");
    assert_eq!(facts.joins, []);
    // Text written by hand is the person's.
    assert!(
        ledger
            .mark(&refunds, "means:amount")
            .is_none_or(|mark| mark.source == Source::Told)
    );

    click("meaning-mark-2", cx);
    until(cx, "why it is believed", |cx| {
        cx.debug_bounds("meaning-wrong").is_some()
    });
    click("meaning-wrong", cx);
    until(cx, "the card gone", |cx| {
        cx.debug_bounds("meaning-wrong").is_none()
    });
    assert!(cx.debug_bounds("meaning-telling").is_some());

    // Or asked about: a conversation, begun with the column.
    click("meaning-mark-2", cx);
    until(cx, "why, again", |cx| {
        cx.debug_bounds("meaning-ask-line").is_some()
    });
    click("meaning-ask-line", cx);
    until(cx, "the question begun", |cx| {
        shell.read_with(cx, |shell, cx| {
            shell.converse_shown() && shell.assistant.read(cx).composed(cx).contains("refunds.")
        })
    });
}

/// What `sales.refunds` is, written on another environment than `here`,
/// whose statistics say its amounts are whole cents there.
fn staging_in_cents(key: &str, here: i64, cx: &VisualTestContext) {
    use sequelizer_context::atlas::{Mark, Source};
    use sequelizer_context::facts;
    use sequelizer_context::fits::ColumnStat;

    let scope_key = key.to_owned();
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let name = Name::new("sales", "refunds");
            let scope = Scope {
                connection: &scope_key,
                database: "",
            };
            let all = store.environments().unwrap();
            let there = all.iter().find(|e| e.id != here).unwrap().id;
            let text = "columns:\n  id:\n    means: \"Its number\"\n  amount:\n    \
                        means: \"Paid back\"\n    unit: cents\n    currency: EUR\n";
            let facts = facts::read_table(text).unwrap();
            let at = std::time::SystemTime::now();
            let write = sequelizer_store::Write {
                text: &facts.to_yaml(),
                shape: None,
                by_ai: true,
                what: "Described",
                at,
            };
            store.write_knowledge(scope, Some(&name), write).unwrap();
            let marks: Vec<(String, Mark)> = facts::fields(&facts)
                .iter()
                .map(|(field, _)| (field.key(), Mark::new(Source::Drafted, at).on(Some(there))))
                .collect();
            store.mark_facts(scope, &name, &marks).unwrap();
            let stat = |type_name: &str, middle| ColumnStat {
                type_name: type_name.into(),
                read: true,
                middle: Some(middle),
                decimals: Some(false),
                ..ColumnStat::default()
            };
            let stats = [
                ("id".into(), stat("integer", 9.0)),
                ("amount".into(), stat("bigint", 1_050.0)),
            ];
            store
                .keep_column_stats(scope, there, &[(name, stats.into())].into(), at)
                .unwrap();
        })
    }))
    .unwrap();
}

/// The facts of `sales.refunds` as answers are told them on `here`, and
/// how many lines nobody has been asked about.
fn told(
    shell: &Entity<Shell>,
    key: &str,
    here: i64,
    cx: &VisualTestContext,
) -> (sequelizer_context::facts::Facts, usize) {
    let key = key.to_owned();
    let catalog = shell.read_with(cx, |s, cx| s.explorer.read(cx).shared_catalog());
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().map(|saved| saved.group.id));
    let asking = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let all = store.environments().unwrap();
            let environment = all.iter().find(|e| e.id == here).unwrap();
            let written = store.all_knowledge(scope).unwrap();
            let catalog = catalog.unwrap();
            let fitted =
                super::meaning::fit::fitted(store, scope, (group, environment), &catalog, written)
                    .unwrap();
            let one = fitted.written.iter().find(|w| w.table.is_some()).unwrap();
            (
                sequelizer_context::facts::read_table(&one.text).unwrap(),
                fitted.unasked.len(),
            )
        })
    });
    wait(asking).unwrap()
}

/// A schema has a page of its own: each table, what a row of it is and how
/// much is described, one pressed opening on its Meaning tab; asked for
/// again, the same page comes forward.
#[gpui::test]
fn a_schemas_page_says_what_its_tables_are(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_schema";
    let (shell, _sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_schema("sales", window, cx);
    });
    until(cx, "its two tables, and Describe it", |cx| {
        cx.debug_bounds("schema-table-1").is_some() && cx.debug_bounds("schema-describe").is_some()
    });
    assert!(cx.debug_bounds("schema-table-2").is_none());
    let lines = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab()?.object.as_ref()?;
            match &tab.view {
                super::Shown::Schema(view) => Some(view.read(cx).said()),
                _ => None,
            }
        })
    };
    assert!(lines(cx).unwrap().iter().all(|(_, row, _)| row.is_none()));
    let tabs = shell.read_with(cx, |s, _| s.tabs.len());
    click("schema-describe", cx);
    until(cx, "both described", |cx| {
        let lines = lines(cx).unwrap_or_default();
        lines.len() == 2 && lines.iter().all(|(_, row, _)| row.is_some())
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.open_schema("sales", window, cx);
    });
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs, "one page");
    click("schema-table-0", cx);
    until(cx, "its Meaning tab", |cx| {
        cx.debug_bounds("meaning-column-0").is_some()
    });
}

/// Sequelizer's own file fails while a description is written: it ends and
/// says why, and another can start.
#[gpui::test]
fn a_description_that_cant_be_kept_ends(cx: &mut TestAppContext) {
    use super::meaning::Meaning;
    use sequelizer_engine::AiAccess;

    let (shell, _sent, cx) = shop_window("sqz_window_unkept", AiAccess::Read, cx);
    let meaning = shell.read_with(cx, |s, _| s.meaning.as_ref().unwrap().view.clone());
    until(cx, "a model to be known", |cx| {
        meaning.read_with(cx, Meaning::can_describe)
    });
    meaning.update(cx, |meaning, cx| {
        meaning.describe_new(vec![Name::new("sales", "refunds")], cx);
        assert!(!meaning.can_describe(cx), "one at a time");
        let fails = |_: &mut sequelizer_store::Store, _: &super::meaning::kept::Place| {
            Err::<(), _>(sequelizer_store::Error::Unreadable("a test".into()))
        };
        meaning.step_on(fails, |_, (), _| panic!("it failed"), cx);
    });
    until(cx, "it to end", |cx| {
        meaning.read_with(cx, Meaning::can_describe)
    });
    let failed = meaning.read_with(cx, |m, _| m.failed().cloned());
    assert!(failed.unwrap().contains("Not kept"), "and it says why");
}

/// A query's rows say what their columns mean, whatever it calls them:
/// pressed, a header has a card, with the way to change it; a computed
/// column has none.
#[gpui::test]
fn a_querys_columns_say_what_they_mean(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_columns";
    let (shell, _sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    cx.update(|_, cx| crate::grid::bind_keys(cx));
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let key = sequelizer_store::database_key(group);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let text = "columns:\n  status:\n    means: \"How far it is\"\n    codes:\n      \
                        \"1\": \"asked\"\n      \"9\": \"test, leave out\"\n";
            let facts = sequelizer_context::facts::read_table(text).unwrap();
            let write = sequelizer_store::Write {
                text: &facts.to_yaml(),
                shape: None,
                by_ai: false,
                what: "Said",
                at: std::time::SystemTime::now(),
            };
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let name = Name::new("sales", "refunds");
            store.write_knowledge(scope, Some(&name), write).unwrap();
        })
    }))
    .unwrap();
    let sql = "SELECT status AS s, status + 1 AS status, amount FROM sales.refunds ORDER BY id";
    shell.update_in(cx, |shell, window, cx| {
        let meaning = shell.meaning.as_ref().unwrap().view.clone();
        meaning.update(cx, super::meaning::Meaning::refresh);
        shell.new_tab(sql, window, cx);
    });
    cx.dispatch_action(crate::editor::RunAll);
    let header = |column: usize, cx: &mut VisualTestContext| {
        shell
            .read_with(cx, |s, cx| {
                let grid = s.active_tab()?.results.read(cx);
                grid.centres(0, column)
            })
            .map(|(_, header)| header)
    };
    // From the heading's menu; the click itself puts the rows in order.
    let press = |column: usize, cx: &mut VisualTestContext| {
        if let Some(at) = header(column, cx) {
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            if cx.debug_bounds("heading-means").is_some() {
                click("heading-means", cx);
            }
        }
    };
    until(cx, "the rows", |cx| header(0, cx).is_some());
    let top = header(0, cx);
    until(cx, "the card", |cx| {
        press(0, cx);
        cx.debug_bounds("told").is_some()
    });
    assert_eq!(header(0, cx), top, "a header pressed leaves the rows there");
    press(1, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("told").is_none(), "computed: nobody's");
    press(0, cx);
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("told").is_none(), "closed by esc");
    press(0, cx);
    cx.run_until_parked();
    click("told-edit", cx);
    until(cx, "its line, to change", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
}

/// What is known of a table is put in the database as SQL the person runs:
/// opened unrun with the way back, and once run nothing is left to write.
#[gpui::test]
fn what_is_known_becomes_the_databases_comments(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_comments";
    let (shell, _sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    let refunds = Name::new("sales", "refunds");
    let (group, here) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.group.id, saved.environment.id)
    });
    staging_in_cents(&sequelizer_store::database_key(group), here, cx);
    let show = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.reload_page(cx);
            shell.show_meaning_of(&refunds, window, cx);
        });
    };
    show(cx);
    until(cx, "the button, this server compared", |cx| {
        cx.debug_bounds("table-comments").is_some() && cx.debug_bounds("table-differs").is_some()
    });
    click("table-comments", cx);
    until(cx, "the SQL", |cx| cx.debug_bounds("came-from").is_some());
    let sql = shell.read_with(cx, |s, cx| {
        let editor = s.active_tab().unwrap().editor.read(cx);
        editor.text().to_string()
    });
    assert!(sql.contains("COMMENT ON COLUMN sales.refunds.amount IS\n  'Paid back';"));
    assert!(!sql.contains("cents"), "not used here, so not written here");
    cx.dispatch_action(crate::editor::RunAll);
    let admin = cx.read(|cx| open(cx.global::<Io>(), NAME));
    until(cx, "the comment", |_| {
        let comment = "SELECT col_description('sales.refunds'::regclass, 4)";
        format!("{:?}", wait(admin.run(comment, 1)).unwrap()).contains("Paid back")
    });
    click("came-back", cx);
    until(cx, "nothing left to write", |cx| {
        cx.debug_bounds("meaning-column-3").is_some() && cx.debug_bounds("table-comments").is_none()
    });
}

/// A line written on staging that this environment's statistics speak
/// against: marked as not used, left out of what answers are told, asked
/// about once, and used again as the person says it is here.
#[gpui::test]
fn a_line_that_differs_here_is_asked_about_and_not_used_until_then(cx: &mut TestAppContext) {
    use sequelizer_context::facts;
    use sequelizer_context::fits::Choice;
    use sequelizer_engine::AiAccess;

    let (shell, _sent, cx) = shop_window("sqz_window_differs", AiAccess::Read, cx);
    let refunds = Name::new("sales", "refunds");
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let here = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().environment.id);
    let key = sequelizer_store::database_key(group);
    staging_in_cents(&key, here, cx);
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.reload_page(cx);
            shell.ask_differs(&refunds, "unit:amount", window, cx);
        });
    });
    // Asked as soon as this server's statistics are in, read by the app.
    until(cx, "the question", |cx| {
        cx.debug_bounds("differs-keep").is_some()
    });
    let told = |cx: &VisualTestContext| told(&shell, &key, here, cx);
    let (used, unasked) = told(cx);
    assert_eq!(used.column("amount").unwrap().unit, None);
    assert_eq!((used.watch.len(), unasked), (1, 1));
    // Nothing of what is known for every environment changed.
    let cents = Some(facts::Unit::Cents);
    assert_eq!(
        kept(&shell, &refunds, cx).0.column("amount").unwrap().unit,
        cents
    );

    cx.simulate_keystrokes("escape");
    until(cx, "the question gone", |cx| {
        cx.debug_bounds("differs-keep").is_none()
    });
    click("table-differs", cx);
    until(cx, "the question again", |cx| {
        cx.debug_bounds("differs-keep").is_some()
    });
    click("differs-keep", cx);
    until(cx, "nothing left to ask", |cx| {
        cx.debug_bounds("differs-keep").is_none() && cx.debug_bounds("table-differs").is_none()
    });
    let (used, unasked) = told(cx);
    assert_eq!(
        used.column("amount").unwrap().unit,
        Some(facts::Unit::Money)
    );
    assert_eq!((used.watch.len(), unasked), (0, 0));
    assert_eq!(
        kept(&shell, &refunds, cx).0.column("amount").unwrap().unit,
        cents
    );

    // The line's own mark asks again, with what was said picked.
    click("meaning-mark-3", cx);
    until(cx, "the question, settled", |cx| {
        cx.debug_bounds("differs-answer-2").is_some()
    });
    click("differs-answer-2", cx);
    click("differs-keep", cx);
    until(cx, "not known after all", |cx| {
        cx.debug_bounds("table-differs").is_some()
    });
    let kept_key = key.clone();
    let choices = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &kept_key,
                database: "",
            };
            store.fit_choices(scope, here).unwrap()
        })
    });
    let choices = wait(choices).unwrap();
    assert_eq!(choices[&refunds]["unit:amount"], Choice::Later);
    assert_eq!(told(cx).1, 0, "an answer doesn't ask again");
}

/// A connection added to a database it hardly looks like is asked about
/// over its window; kept separate, all that is kept follows it out.
#[gpui::test]
fn a_database_unlike_the_one_it_was_added_to_can_be_kept_separate(cx: &mut TestAppContext) {
    use sequelizer_context::{Catalog, Table};
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_misfit";
    let (shell, _sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    assert!(cx.debug_bounds("misfit-separate").is_none());
    let other = cx.read(|cx| saved_to(cx.global::<Local>(), "sqz_window_misfit_other").id);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let joining = sequelizer_store::Joining::Group(group);
            store.move_to_group(other, joining, false).unwrap();
            let all = store.connections().unwrap();
            let other = all.iter().find(|c| c.id == other).unwrap();
            let scope = Scope {
                connection: &other.name,
                database: &other.database,
            };
            let tables = ["visits", "campaigns", "vouchers", "clicks"];
            let tables = tables.map(|t| Table::new(Name::new("web", t), Vec::new()));
            let cached = Catalog::new(tables.into());
            store.save_catalog(scope, "v1", &cached).unwrap();
        })
    }))
    .unwrap();
    shell.update(cx, |shell, cx| shell.read_structure(cx));
    until(cx, "what doesn't match", |cx| {
        cx.debug_bounds("misfit-separate").is_some()
    });
    click("misfit-separate", cx);
    until(cx, "a database of its own", |cx| {
        cx.debug_bounds("misfit-separate").is_none()
    });
    shell.read_with(cx, |s, cx| {
        let own = s.saved.as_ref().unwrap().group.id;
        assert_ne!(own, group);
        let meaning = s.meaning.as_ref().unwrap().view.read(cx);
        assert!(meaning.is_kept_under(&sequelizer_store::database_key(own)));
    });
}

/// Types `text` over whatever the field `which` along the word's dialog
/// holds.
fn write_word(which: usize, text: &str, cx: &mut VisualTestContext) {
    let field = ["word-name", "word-means", "word-sql", "word-also"][which];
    click(field, cx);
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input(text);
}

/// A word people use is written by hand: its SQL tried as it is kept, one
/// that doesn't run kept only once that was said, changed in its place,
/// and removed.
#[gpui::test]
fn a_word_people_use_is_written_tried_and_removed(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_word";
    let (shell, sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    let (group, here) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.group.id, saved.environment.id)
    });
    staging_in_cents(&sequelizer_store::database_key(group), here, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.reload_page(cx);
        shell.show_page(window, cx);
    });
    until(cx, "its setup", |cx| {
        cx.debug_bounds("meaning-cancel").is_some()
    });
    click("meaning-cancel", cx);
    until(cx, "the words", |cx| {
        cx.debug_bounds("meaning-word-add").is_some()
    });
    let words = |cx: &VisualTestContext| {
        let meaning = shell.read_with(cx, |s, _| s.meaning.as_ref().unwrap().view.clone());
        meaning.read_with(cx, |m, _| m.words())
    };
    let sent_before = sent.lock().unwrap().len();
    click("meaning-word-add", cx);
    until(cx, "the dialog", |cx| {
        cx.debug_bounds("word-keep").is_some()
    });
    write_word(0, "Paid back", cx);
    write_word(1, "What went back to customers", cx);
    write_word(2, "sum(refunds.nothing)", cx);
    click("word-keep", cx);
    until(cx, "the server's reason", |cx| {
        cx.debug_bounds("word-failed").is_some()
    });
    assert!(words(cx).is_empty(), "not kept yet");
    write_word(2, "sum(refunds.amount)", cx);
    click("word-keep", cx);
    until(cx, "kept", |cx| words(cx).len() == 1);
    assert_eq!(
        words(cx),
        [("Paid back".to_owned(), "sum(refunds.amount)".to_owned())]
    );

    click("meaning-word-0", cx);
    until(cx, "the dialog", |cx| {
        cx.debug_bounds("word-keep").is_some()
    });
    write_word(0, "Refunded", cx);
    click("word-keep", cx);
    until(cx, "renamed in its place", |cx| {
        let words = words(cx);
        words.len() == 1 && words.iter().any(|(name, _)| name == "Refunded")
    });

    click("meaning-word-0", cx);
    until(cx, "Remove", |cx| cx.debug_bounds("word-remove").is_some());
    click("word-remove", cx);
    until(cx, "gone", |cx| words(cx).is_empty());
    assert_eq!(sent.lock().unwrap().len(), sent_before, "nothing sent");
}

/// How this environment differs has a page: the lines its statistics speak
/// against, each looked at and settled there, and how the rest was held
/// against them.
#[gpui::test]
fn how_an_environment_differs_is_a_page(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_fitting";
    let (shell, _sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    let (group, here) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.group.id, saved.environment.id)
    });
    let key = sequelizer_store::database_key(group);
    staging_in_cents(&key, here, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.reload_page(cx);
        shell.show_page(window, cx);
    });
    // The fixture leaves Describe it's setup over the page.
    until(cx, "its setup", |cx| {
        cx.debug_bounds("meaning-cancel").is_some()
    });
    click("meaning-cancel", cx);
    until(cx, "the way to it, this server compared", |cx| {
        let meaning = shell.read_with(cx, |s, _| s.meaning.as_ref().map(|m| m.view.clone()));
        meaning.is_some_and(|m| m.read_with(cx, |m, _| m.not_used() == 1))
            && cx.debug_bounds("meaning-differs").is_some()
    });
    click("meaning-differs", cx);
    until(cx, "the line, and the rest", |cx| {
        cx.debug_bounds("fitting-look-0").is_some() && cx.debug_bounds("fitting-agree").is_some()
    });
    click("fitting-agree", cx);
    until(cx, "the one that agrees", |cx| {
        cx.debug_bounds("fitting-agree-0").is_some()
    });
    click("fitting-check", cx);
    until(cx, "asked again", |cx| {
        let meaning = shell.read_with(cx, |s, _| s.meaning.as_ref().unwrap().view.clone());
        meaning.read_with(cx, |m, _| !m.is_checking())
    });
    click("fitting-look-0", cx);
    until(cx, "what it asks", |cx| {
        cx.debug_bounds("differs-keep").is_some()
    });
    click("differs-keep", cx);
    until(cx, "settled: said for here", |cx| {
        cx.debug_bounds("fitting-look-0").is_none() && cx.debug_bounds("fitting-said").is_some()
    });
    click("fitting-close", cx);
    until(cx, "the page again", |cx| {
        cx.debug_bounds("meaning-differs").is_some()
    });
}

/// "What it changed" asks the questions answered before again, only once
/// pressed: each is written afresh from what is known now, both queries run
/// as the person, and nothing of it becomes a conversation or sends a row.
#[gpui::test]
fn questions_asked_before_are_asked_again(cx: &mut TestAppContext) {
    use sequelizer_engine::AiAccess;

    const NAME: &str = "sqz_window_asked";
    let (shell, sent, cx) = shop_window(NAME, AiAccess::Read, cx);
    click("meaning-cancel", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    let scope = Scope {
        connection: NAME,
        database: NAME,
    };
    // Oldest first: the page lists the newest first.
    let asked = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            for (question, sql) in [
                ("What is it like?", "SELECT 1"),
                ("How much sales?", "SELECT sum(amount) FROM sales.refunds"),
                (
                    "How much sales, all told?",
                    "SELECT sum(amount) FROM sales.refunds WHERE status = 1",
                ),
            ] {
                let at = std::time::SystemTime::now();
                let thread = store.start_thread(scope, question, at).unwrap();
                let turn = sequelizer_store::ThreadTurn {
                    question: question.into(),
                    steps: Vec::new(),
                    answer: "It is.".into(),
                    model: "lmstudio/none".into(),
                    input_tokens: None,
                    output_tokens: None,
                    cost_usd: None,
                    query: Some(sequelizer_store::ThreadQuery {
                        sql: sql.into(),
                        name: "Sales".into(),
                        whose: sequelizer_store::Whose::Written,
                        read_at: Some(at),
                        chart: None,
                        rows: None,
                    }),
                    about: None,
                    aside: false,
                };
                store.add_thread_turn(thread, &turn).unwrap();
            }
        })
    });
    wait(asked).unwrap();
    let before = sent.lock().unwrap().len();
    let meaning = shell.read_with(cx, |s, _| Entity::clone(&s.meaning.as_ref().unwrap().view));
    meaning.update(cx, super::meaning::Meaning::open_asked);
    until(cx, "the questions", |cx| {
        cx.debug_bounds("asked-ask").is_some()
    });
    assert_eq!(sent.lock().unwrap().len(), before, "only once pressed");
    click("asked-ask", cx);
    until(cx, "all three", |cx| {
        meaning.read_with(cx, |m, _| m.asked_again().is_some())
    });
    let (changed, said) = meaning.read_with(cx, |m, _| m.asked_again()).unwrap();
    assert_eq!(changed, [Some(true), Some(false), None]);
    assert_eq!(
        said,
        "Same words, same model. 1 of 2 answers changed. 1 couldn\u{2019}t be answered now."
    );
    assert!(
        sent.lock()
            .unwrap()
            .iter()
            .skip(before)
            .all(|asked| !asked.contains("Answer the question from these rows")),
        "no row is sent"
    );
    let (threads, log) = wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            (
                store.threads(scope, 10).unwrap().len(),
                store.audit_log(scope, 50).unwrap(),
            )
        })
    }))
    .unwrap();
    assert_eq!(threads, 3, "none of it is a conversation");
    let theirs = log
        .iter()
        .filter(|entry| &*entry.outcome == "ok, asked again by the person")
        .count();
    assert_eq!(theirs, 5, "three as they were, two written now");
    click("asked-close", cx);
    assert!(cx.debug_bounds("asked-close").is_none());
}

/// The shop's window, in Converse, nothing described and its tables read.
fn shop_converse<'a>(
    name: &'static str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    &'a mut VisualTestContext,
) {
    let (shell, sent, cx) = shop_window(name, sequelizer_engine::AiAccess::Read, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    until(cx, "Converse", |cx| {
        cx.debug_bounds("rail-converse").is_some()
    });
    click("rail-converse", cx);
    (shell, sent, cx)
}

/// Asks `question` in the conversation shown.
fn asks(shell: &Entity<Shell>, question: &str, cx: &mut VisualTestContext) {
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert!(assistant.update(cx, |a, cx| a.ask(question, cx)));
}

/// The whole database is described from a conversation, which ends on
/// what came of it: what only a person knows is answered in place, and
/// its buttons lead to the page and to the questions asked before.
#[gpui::test]
fn a_conversation_describes_the_database_and_asks_in_place(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_converse_describe", cx);
    asks(&shell, "Describe this database and everything in it", cx);
    until(cx, "what came of it", |cx| {
        cx.debug_bounds("described-open").is_some()
    });
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 3, "two tables and the whole, no question");
    }
    let refunds = Name::new("sales", "refunds");
    assert!(!kept(&shell, &refunds, cx).0.is_empty());
    assert!(cx.debug_bounds("converse-made-0").is_some());

    click("asking-choice-0", cx);
    until(cx, "the answer kept", |cx| {
        !kept(&shell, &refunds, cx).0.leave_out.is_empty()
    });
    assert!(cx.debug_bounds("asking-choice-0").is_none(), "asked once");

    click("described-changed", cx);
    shell.read_with(cx, |shell, cx| {
        assert!(!shell.converse_shown());
        let meaning = shell.meaning.as_ref().unwrap().view.read(cx);
        assert_eq!(meaning.stage(), super::meaning::Stage::Asked);
    });
    shell.update_in(cx, Shell::open_converse);
    cx.run_until_parked();
    click("described-open", cx);
    shell.read_with(cx, |shell, cx| {
        let meaning = shell.meaning.as_ref().unwrap().view.read(cx);
        assert_eq!(meaning.stage(), super::meaning::Stage::Described);
    });
}

/// A table an answer points at is a card with its columns, kept among what
/// the conversation made: it opens in Explorer, or goes with the next
/// question.
#[gpui::test]
fn a_table_an_answer_points_at_is_a_card(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_table_card", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |assistant, cx| {
        assistant.show_answer(
            "In refunds, by its status.\n\n[Open it](sequelizer:table/sales.refunds.status)",
            sequelizer_engine::AiAccess::Read,
            cx,
        );
    });
    until(cx, "the card", |cx| cx.debug_bounds("table-card").is_some());
    assert!(cx.debug_bounds("converse-made-0").is_some());
    click("table-ask", cx);
    shell.read_with(cx, |shell, cx| {
        let assistant = shell.assistant.read(cx);
        assert_eq!(assistant.attached(), [Box::<str>::from("sales.refunds")]);
    });
    click("table-open", cx);
    shell.read_with(cx, |shell, _| {
        assert!(!shell.converse_shown());
        assert!(shell.active_tab().unwrap().object.is_some());
    });
}

/// Leaving the conversation lets a description go on; Stop ends it, and
/// writes nothing more.
#[gpui::test]
fn a_description_outlives_its_conversation_but_not_stop(cx: &mut TestAppContext) {
    use super::assistant::Assistant;

    let (shell, _sent, cx) = shop_converse("sqz_window_converse_stop", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let runs = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let meaning = shell.meaning.as_ref().unwrap().view.read(cx);
            meaning.progress().is_some()
        })
    };
    asks(&shell, "Describe the whole database", cx);
    until(cx, "it under way", |cx| runs(&shell, cx));
    assistant.update(cx, Assistant::stop);
    cx.run_until_parked();
    assert!(!runs(&shell, cx));
    assert!(
        kept(&shell, &Name::new("sales", "refunds"), cx)
            .0
            .is_empty()
    );

    asks(&shell, "Describe the whole database", cx);
    until(cx, "it under way again", |cx| runs(&shell, cx));
    assistant.update(cx, Assistant::forget);
    until(cx, "it done", |cx| !runs(&shell, cx));
    assert_eq!(assistant.read_with(cx, |a, _| a.asked_count()), 0);
    until(cx, "both tables kept", |cx| {
        ["orders", "refunds"]
            .iter()
            .all(|table| !kept(&shell, &Name::new("sales", table), cx).0.is_empty())
    });
}

/// What a person says is so is kept as theirs before it is answered, goes
/// with the answer, and is taken back in one press.
#[gpui::test]
fn what_is_said_in_a_conversation_is_kept_used_and_undone(cx: &mut TestAppContext) {
    use sequelizer_context::atlas::Source;

    let (shell, sent, cx) = shop_converse("sqz_window_converse_told", cx);
    let refunds = Name::new("sales", "refunds");
    let said = "In refunds, status 9 are tests, they shouldn't count";
    asks(&shell, said, cx);
    until(cx, "it kept", |cx| cx.debug_bounds("told-undo").is_some());
    let (facts, ledger) = kept(&shell, &refunds, cx);
    assert_eq!(&*facts.leave_out[0].keep, "status <> 9");
    let mark = ledger.mark(&refunds, "leave-out:status <> 9").unwrap();
    assert_eq!(mark.source, Source::Told);
    assert_eq!(sent.lock().unwrap().len(), 1, "nothing to answer yet");

    asks(&shell, "Which refunds look odd?", cx);
    until(cx, "an answer told of it", |_| {
        let sent = sent.lock().unwrap();
        sent.iter()
            .any(|asked| asked.contains("look odd") && asked.contains("status <> 9"))
    });
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the answer", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });

    click("told-undo", cx);
    until(cx, "it taken back", |cx| {
        kept(&shell, &refunds, cx).0.leave_out.is_empty()
    });
    assert!(cx.debug_bounds("told-undo").is_none());
}

/// What the rows speak against isn't kept until the person has seen the
/// figures: left as it was, or kept, and then the answer is made with it.
#[gpui::test]
fn what_the_rows_speak_against_waits_for_the_person(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_converse_against", cx);
    let refunds = Name::new("sales", "refunds");
    let said = "In refunds only 9 is real, the rest are tests";
    let rules = |cx: &VisualTestContext| kept(&shell, &refunds, cx).0.leave_out.len();
    asks(&shell, said, cx);
    until(cx, "the figures", |cx| {
        cx.debug_bounds("against-leave").is_some()
    });
    assert_eq!(rules(cx), 0);
    click("against-leave", cx);
    until(cx, "it left", |cx| {
        cx.debug_bounds("against-leave").is_none()
    });
    assert_eq!((rules(cx), sent.lock().unwrap().len()), (0, 1));

    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the turn ended", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    asks(&shell, said, cx);
    until(cx, "the figures again", |cx| {
        cx.debug_bounds("against-mine").is_some()
    });
    assert_eq!(sent.lock().unwrap().len(), 2, "no answer spent on it");
    until(cx, "the turn ended again", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    // Pressed while the turn is still being filed, it waits for that.
    assistant.update(cx, crate::shell::Assistant::write_never);
    click("against-mine", cx);
    until(cx, "it kept", |cx| rules(cx) == 1);
    assert_eq!(sent.lock().unwrap().len(), 2, "the turn hasn't ended");
    assistant.update(cx, crate::shell::Assistant::ended);
    until(cx, "an answer made with it", |_| {
        let sent = sent.lock().unwrap();
        let answers = sent.iter().skip(2);
        answers
            .into_iter()
            .any(|asked| asked.contains("status = 9"))
    });
    assert_eq!(
        rules(cx),
        1,
        "the database's one environment: anyone's line"
    );
}

/// Kept all the same where the database has another environment, it is
/// used here alone: the line all of them share stays, and what was said
/// here can be taken back. A line changed by hand is held against the
/// rows too.
#[gpui::test]
fn what_the_rows_speak_against_is_kept_for_here_alone(cx: &mut TestAppContext) {
    use sequelizer_context::facts::Unit;

    let access = sequelizer_engine::AiAccess::Read;
    let (shell, _sent, cx) = shop_window("sqz_window_against_here", access, cx);
    let refunds = Name::new("sales", "refunds");
    let (group, here, id) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.group.id, saved.environment.id, saved.id)
    });
    // The same database on another environment.
    let other = cx.read(|cx| saved_to(cx.global::<Local>(), "sqz_window_against_there").id);
    assert_ne!(other, id);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let all = store.environments().unwrap();
            let elsewhere = all.iter().find(|e| e.id != here).unwrap().id;
            store.move_connection(other, elsewhere).unwrap();
            store
                .move_to_group(other, sequelizer_store::Joining::Group(group), false)
                .unwrap();
        })
    }))
    .unwrap();
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.reload_page(cx);
            let table = sequelizer_engine::ObjectKind::Table;
            shell.open_object("sales", "refunds", table, true, true, window, cx);
        });
    });
    show_meaning(cx);
    until(cx, "the lines", |cx| {
        cx.debug_bounds("meaning-column-3").is_some()
    });
    click("meaning-telling", cx);
    cx.simulate_input("amount is in cents");
    cx.simulate_keystrokes("enter");
    until(cx, "the figures", |cx| {
        cx.debug_bounds("against-mine").is_some()
    });
    let shared = |cx: &VisualTestContext| {
        let facts = kept(&shell, &refunds, cx).0;
        (
            facts.column("status").is_some(),
            facts.column("amount").and_then(|c| c.unit),
        )
    };
    assert_eq!(shared(cx), (true, None), "the rest of it is kept");
    click("against-mine", cx);
    let key = sequelizer_store::database_key(group);
    let used = |cx: &VisualTestContext| {
        let facts = told(&shell, &key, here, cx).0;
        facts.column("amount").and_then(|c| c.unit)
    };
    until(cx, "it used here", |cx| used(cx) == Some(Unit::Cents));
    assert_eq!(shared(cx), (true, None), "the others don't use it");

    // Until it is drawn its place is empty, and a press is the line's.
    until(cx, "its mark", |cx| {
        let mark = cx.debug_bounds("meaning-mark-3");
        mark.is_some_and(|mark| mark.size.height > gpui::px(0.))
    });
    click("meaning-mark-3", cx);
    until(cx, "why it is so", |cx| {
        cx.debug_bounds("meaning-take-back").is_some()
    });
    click("meaning-take-back", cx);
    until(cx, "it taken back", |cx| used(cx).is_none());

    // By hand: amounts aren't order numbers.
    click("meaning-column-3", cx);
    until(cx, "the line's dialog", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
    cx.simulate_input("Paid back");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("orders.id");
    click("meaning-edit-keep", cx);
    until(cx, "its figures", |cx| {
        cx.debug_bounds("against-leave").is_some()
    });
    let facts = kept(&shell, &refunds, cx).0;
    assert_eq!(
        facts
            .column("amount")
            .unwrap()
            .means
            .as_ref()
            .unwrap()
            .as_str(),
        "Paid back"
    );
    assert_eq!(facts.joins, []);
}

/// A column marked personal in Meaning, with nothing said in the database:
/// the AI's session keeps its values back from the next read on, a query
/// that would tell them is refused, and no request to the model has them.
/// Reads `sql` as a check of what is known does: through the AI's session.
fn checked(
    assistant: &Entity<super::assistant::Assistant>,
    sql: &str,
    cx: &mut VisualTestContext,
) -> super::assistant::draft::Probed {
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let heard = std::rc::Rc::clone(&answer);
    let sql = sql.to_owned(); // the task outlives this call
    assistant.update(cx, |_, cx| {
        cx.spawn(async move |this, cx| {
            let rows = super::assistant::draft::read(&this, &sql, cx).await;
            *heard.borrow_mut() = Some(rows);
        })
        .detach();
    });
    until(cx, "the read", |_| answer.borrow().is_some());
    answer.take().unwrap()
}

#[gpui::test]
fn a_column_marked_personal_is_kept_from_the_ai(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, sent, cx) = shop_window("sqz_window_personal", access, cx);
    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let mark = |text: &'static str, cx: &VisualTestContext| {
        wait(cx.read(|cx| {
            cx.global::<Local>().ask(move |store| {
                let key = sequelizer_store::database_key(group);
                let scope = Scope {
                    connection: &key,
                    database: "",
                };
                let write = sequelizer_store::Write {
                    text,
                    shape: None,
                    by_ai: false,
                    what: "You said: so",
                    at: std::time::SystemTime::now(),
                };
                let orders = Name::new("sales", "orders");
                store.write_knowledge(scope, Some(&orders), write).unwrap();
            })
        }))
        .unwrap();
    };
    let read = |sql: &str, cx: &mut VisualTestContext| {
        let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
        checked(&assistant, sql, cx)
    };
    // A local environment sends personal columns unless told otherwise.
    let id = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().id);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            use sequelizer_engine::{AiPrivacy, Protection};
            let audit = sequelizer_store::Audit {
                scope: Scope {
                    connection: "sqz_window_personal",
                    database: "sqz_window_personal",
                },
                actor: sequelizer_store::Actor::Person,
                surface: sequelizer_engine::Surface::Work,
                sql: "AI privacy",
                question: None,
                approved_by: None,
                outcome: "ok",
            };
            let privacy = AiPrivacy::default_for(Protection::Shared);
            store.set_ai_privacy(id, privacy, &audit).unwrap();
        })
    }))
    .unwrap();
    let note = "SELECT note FROM sales.orders ORDER BY id LIMIT 1";
    let value = |rows: super::assistant::draft::Probed| rows.expect("read")[0][0].clone();
    assert_eq!(value(read(note, cx)).as_deref(), Some("marker-zq"));

    mark(
        "# sequelizer facts 1\ncolumns:\n  note:\n    personal: yes\n",
        cx,
    );
    assert_eq!(value(read(note, cx)).as_deref(), Some("<redacted>"));
    let filtered = "SELECT count(*) FROM sales.orders WHERE note LIKE 'marker%'";
    assert!(read(filtered, cx).is_err());

    // Describing the database reads its rows too.
    click("meaning-start", cx);
    until(cx, "the description", |cx| {
        cx.debug_bounds("meaning-answer").is_some()
    });
    {
        let sent = sent.lock().unwrap();
        assert!(sent.iter().any(|s| s.contains("<redacted>")));
        assert!(!sent.iter().any(|s| s.contains("marker-zq")));
    }

    // Unmarked, it is read again.
    mark(
        "# sequelizer facts 1\ncolumns:\n  note:\n    means: \"Anything\"\n",
        cx,
    );
    assert_eq!(value(read(note, cx)).as_deref(), Some("marker-zq"));
}

/// An environment made protected in Settings is protected in a window
/// already open on it, its table tabs included, and what was read for
/// the assistant stays read.
#[gpui::test]
fn an_environment_made_protected_is_so_in_open_windows(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, _, cx) = shop_window("sqz_window_protected", access, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.reading_tables())
    });
    let own = shell.read_with(cx, |s, _| {
        assert!(!s.protected());
        s.saved.as_ref().unwrap().environment.clone()
    });
    cx.update(|window, cx| {
        let table = sequelizer_engine::ObjectKind::Table;
        shell.update(cx, |s, cx| {
            s.open_object("sales", "orders", table, true, true, window, cx);
        });
    });
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let protected = sequelizer_engine::Protection::Protected;
            let changed = store.change_environment(own.id, "Live", protected, own.hue);
            changed.unwrap().unwrap();
        })
    }))
    .unwrap();
    shell.update(cx, |shell, cx| shell.saved_again(cx));
    until(cx, "it protected", |cx| {
        shell.read_with(cx, |s, _| s.protected())
    });
    shell.read_with(cx, |s, cx| {
        assert_eq!(&*s.environment().unwrap().name, "Live");
        let object = s.active_tab().unwrap().object.as_ref().unwrap();
        assert!(object.table().unwrap().read(cx).asks_to_confirm());
        assert!(!s.assistant.read(cx).reading_tables());
    });
}

/// Whether the window knows `sales.orders.note` as personal.
fn note_is_personal(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, cx| {
        let meaning = s.meaning.as_ref().unwrap().view.read(cx);
        let used = meaning.used_here(&Name::new("sales", "orders"));
        used.is_some_and(|(_, facts, _)| facts.column("note").is_some_and(|c| c.personal))
    })
}

/// Marks `note` personal and moves the window's connection to a protected
/// environment, both behind the window; and one that isn't.
fn note_marked(
    (id, group): (i64, i64),
    cx: &VisualTestContext,
) -> (sequelizer_store::SavedConnection, i64) {
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let key = sequelizer_store::database_key(group);
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let write = sequelizer_store::Write {
                text: "# sequelizer facts 1\ncolumns:\n  note:\n    personal: yes\n",
                shape: None,
                by_ai: false,
                what: "You said: so",
                at: std::time::SystemTime::now(),
            };
            let orders = Name::new("sales", "orders");
            store.write_knowledge(scope, Some(&orders), write).unwrap();
            let environments = store.environments().unwrap();
            let closed = environments.iter().find(|e| e.is_protected()).unwrap();
            store.move_connection(id, closed.id).unwrap();
            let open = environments.iter().find(|e| !e.is_protected()).unwrap().id;
            (store.connections().unwrap().pop().unwrap(), open)
        })
    }))
    .unwrap()
}

/// What was said of single lines on one environment of `group`.
fn choices(
    (group, environment): (i64, i64),
    cx: &VisualTestContext,
) -> std::collections::BTreeMap<Name, sequelizer_context::fits::Choices> {
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let key = sequelizer_store::database_key(group);
            let scope = Scope {
                connection: &key,
                database: "",
            };
            store.fit_choices(scope, environment).unwrap()
        })
    }))
    .unwrap()
}

/// Lets the AI read `note` on environment `here`, behind the window.
fn let_through((group, here): (i64, i64), cx: &VisualTestContext) {
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let key = sequelizer_store::database_key(group);
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let (line, off) = (
                sequelizer_context::fits::personal_key("note"),
                sequelizer_context::fits::Choice::NotPersonal,
            );
            let orders = Name::new("sales", "orders");
            store.choose_fit(scope, here, &orders, &line, &off).unwrap();
        })
    }))
    .unwrap();
}

fn note_dialog(cx: &mut VisualTestContext) {
    click("meaning-column-1", cx);
    until(cx, "the line's dialog", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
}

fn dialog_gone(cx: &mut VisualTestContext) {
    until(cx, "the line kept", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_none()
    });
}

/// Letting the AI read a personal column counts for this environment
/// alone; a protected one takes the database's name first.
#[gpui::test]
fn a_personal_column_is_let_through_on_one_environment(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, _, cx) = shop_window("sqz_window_unmark", access, cx);
    let saved = shell.read_with(cx, |s, _| s.saved.clone().unwrap());
    let (id, group) = (saved.id, saved.group.id);
    let (moved, open) = note_marked((id, group), cx);
    let here = moved.environment.id;
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.moved_to(moved, cx);
            shell.open_object(
                "sales",
                "orders",
                sequelizer_engine::ObjectKind::Table,
                true,
                true,
                window,
                cx,
            );
        });
    });
    show_meaning(cx);
    // Its mark was written behind the window: read once it has moved.
    until(cx, "the column marked", |cx| note_is_personal(&shell, cx));
    cx.run_until_parked();
    note_dialog(cx);
    assert!(cx.debug_bounds("meaning-unmark").is_none());
    click("meaning-personal-1", cx);
    until(cx, "the name asked for", |cx| {
        cx.debug_bounds("meaning-unmark").is_some()
    });
    click("meaning-edit-keep", cx);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("meaning-edit-keep").is_some(),
        "nothing is kept without the name"
    );
    click("meaning-unmark", cx);
    cx.simulate_input("sqz_window_unmark");
    click("meaning-edit-keep", cx);
    dialog_gone(cx);

    let orders = Name::new("sales", "orders");
    let (facts, _) = kept(&shell, &orders, cx);
    assert!(facts.column("note").unwrap().personal, "still so for all");
    let said = choices((group, here), cx);
    assert!(sequelizer_context::fits::not_personal(
        &said[&orders],
        "note"
    ));
    let elsewhere = choices((group, open), cx);
    assert!(elsewhere.is_empty(), "{here}, not {open}: {elsewhere:?}");

    // Personal here again, with nothing to type.
    note_dialog(cx);
    click("meaning-personal-0", cx);
    click("meaning-edit-keep", cx);
    dialog_gone(cx);
    assert!(choices((group, here), cx).is_empty());

    // Let through behind an open dialog that says it is on: pressing On
    // there keeps it on all the same.
    until(cx, "the mark back", |cx| note_is_personal(&shell, cx));
    note_dialog(cx);
    let_through((group, here), cx);
    assert!(!choices((group, here), cx).is_empty());
    click("meaning-personal-0", cx);
    click("meaning-edit-keep", cx);
    dialog_gone(cx);
    assert!(choices((group, here), cx).is_empty());
}

/// Opens `sales.refunds` where production, as last read on this Mac,
/// calls `amount` `paid`, and what is known is written under that name.
fn paid_on_production((shell, there): (&Entity<Shell>, &'static str), cx: &mut VisualTestContext) {
    use sequelizer_context::{Catalog, Column, Table};

    let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
    let other = cx.read(|cx| saved_to(cx.global::<Local>(), there).id);
    wait(cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let all = store.environments().unwrap();
            let production = all.iter().find(|e| e.is_protected()).unwrap().id;
            store.move_connection(other, production).unwrap();
            store
                .move_to_group(other, sequelizer_store::Joining::Group(group), false)
                .unwrap();
            let name = Name::new("sales", "refunds");
            let columns = [
                ("id", "integer"),
                ("order_id", "integer"),
                ("status", "integer"),
                ("paid", "numeric"),
            ];
            let columns = columns.map(|(name, kind)| Column::new(name, kind));
            let before = Catalog::new(vec![Table::new(name.clone(), columns.to_vec())]);
            let at = std::time::SystemTime::now();
            let read = Scope {
                connection: there,
                database: there,
            };
            store.note_catalog(read, "old", &before, at).unwrap();
            let key = sequelizer_store::database_key(group);
            let scope = Scope {
                connection: &key,
                database: "",
            };
            let write = sequelizer_store::Write {
                text: "# sequelizer facts 1\nleave_out:\n  - keep: \"paid > 0\"\n    \
                       why: \"Empty ones\"\ncolumns:\n  paid:\n    means: \"Given back\"\n    \
                       personal: yes\n",
                shape: None,
                by_ai: false,
                what: "You said: so",
                at,
            };
            store.write_knowledge(scope, Some(&name), write).unwrap();
        })
    }))
    .unwrap();
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.reload_page(cx);
            let table = sequelizer_engine::ObjectKind::Table;
            shell.open_object("sales", "refunds", table, true, true, window, cx);
        });
    });
    show_meaning(cx);
    until(cx, "the question", |cx| {
        cx.debug_bounds("renamed-same").is_some()
    });
}

/// A renamed column is asked about once. The same thing, it is one line
/// under both names: read here by its name here, and kept, whatever is
/// changed here, under the one it had.
#[gpui::test]
fn a_renamed_column_keeps_its_line_under_both_names(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, sent, cx) = shop_window("sqz_window_renamed", access, cx);
    let refunds = Name::new("sales", "refunds");
    paid_on_production((&shell, "sqz_window_renamed_there"), cx);
    let (key, here) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (
            sequelizer_store::database_key(saved.group.id),
            saved.environment.id,
        )
    });
    let facts = told(&shell, &key, here, cx).0;
    let guarded = facts.column("amount").unwrap();
    assert!(guarded.personal && guarded.means.is_none(), "not used yet");

    click("renamed-same", cx);
    until(cx, "it answered", |cx| {
        cx.debug_bounds("renamed-same").is_none()
    });
    until(cx, "what production calls it", |cx| {
        cx.debug_bounds("renamed-elsewhere").is_some()
    });
    let facts = told(&shell, &key, here, cx).0;
    assert!(facts.column("paid").is_none());
    assert_eq!(
        facts
            .column("amount")
            .unwrap()
            .means
            .as_ref()
            .unwrap()
            .as_str(),
        "Given back"
    );
    assert_eq!(&*facts.leave_out[0].keep, "amount > 0");

    click("meaning-column-3", cx);
    until(cx, "the line's dialog", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
    cx.simulate_input("Paid back, not ");
    click("meaning-edit-keep", cx);
    until(cx, "it kept", |cx| {
        let facts = kept(&shell, &refunds, cx).0;
        let paid = facts.column("paid").and_then(|c| c.means.as_ref());
        paid.is_some_and(|means| means.as_str().contains("Paid back"))
    });
    until(cx, "the dialog gone", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_none()
    });
    let facts = kept(&shell, &refunds, cx).0;
    assert_eq!(facts.columns.len(), 1, "one line for both");
    assert_eq!(facts.columns[0].also, [Box::<str>::from("amount")]);
    assert_eq!(&*facts.leave_out[0].keep, "paid > 0");

    // For here alone, the line the others share stays as it was.
    let means = |facts: &sequelizer_context::facts::Facts, column: &str| {
        let said = facts.column(column).unwrap().means.as_ref();
        said.unwrap().as_str().to_owned()
    };
    let shared = means(&facts, "paid");
    for (press, words) in [("meaning-shared-1", "Only here"), ("", "Still only here")] {
        click("meaning-column-3", cx);
        until(cx, "the line's dialog again", |cx| {
            cx.debug_bounds("meaning-shared-1").is_some()
        });
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input(words);
        if !press.is_empty() {
            click(press, cx);
        }
        click("meaning-edit-keep", cx);
        until(cx, "it kept for here", |cx| {
            cx.debug_bounds("meaning-edit-keep").is_none()
        });
        assert_eq!(means(&kept(&shell, &refunds, cx).0, "paid"), shared);
        assert_eq!(means(&told(&shell, &key, here, cx).0, "amount"), words);
    }
    click("meaning-column-3", cx);
    until(cx, "the line's dialog, for all of them", |cx| {
        cx.debug_bounds("meaning-shared-0").is_some()
    });
    click("meaning-shared-0", cx);
    click("meaning-edit-keep", cx);
    until(cx, "it kept for all", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_none()
    });
    let facts = kept(&shell, &refunds, cx).0;
    assert_eq!(means(&facts, "paid"), "Still only here");
    assert_eq!(
        means(&told(&shell, &key, here, cx).0, "amount"),
        "Still only here"
    );
    assert_eq!(sent.lock().unwrap().len(), 0, "nothing was sent");
}

/// Different things: what was known stays with the old name, and it isn't
/// asked again.
#[gpui::test]
fn two_different_columns_are_not_asked_about_again(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, _sent, cx) = shop_window("sqz_window_apart", access, cx);
    paid_on_production((&shell, "sqz_window_apart_there"), cx);
    click("renamed-apart", cx);
    until(cx, "it answered", |cx| {
        cx.debug_bounds("renamed-apart").is_none()
    });
    let (facts, ledger) = kept(&shell, &Name::new("sales", "refunds"), cx);
    assert_eq!(facts.columns[0].also.len(), 0);
    let refunds = Name::new("sales", "refunds");
    assert!(ledger.mark(&refunds, "apart:paid>amount").is_some());
}

/// The model names a value the question hasn't: told there is none, it
/// writes the query again and the answer comes.
#[gpui::test]
fn a_query_that_names_a_value_nobody_gave_is_put_right(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") && !asked.contains("use no :v at all") {
            "```sql\nSELECT count(*) FROM sales.refunds WHERE id >= :v1\n```".to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
    let (shell, _, cx) = shop_answered(
        "sqz_window_unnamed",
        sequelizer_engine::AiAccess::SuggestOnly,
        reply,
        cx,
    );
    shell.update_in(cx, Shell::open_converse);
    asks(&shell, "How much sales?", cx);
    until(cx, "the query, put right", |cx| {
        cx.debug_bounds("ask-run").is_some()
    });
    assert!(cx.debug_bounds("ask-again").is_none());
}

/// Given up on, an answer isn't a dead end: it says so without our own
/// words for things, and is asked again, in other words, or put right by
/// hand; so it is once its conversation is opened again.
#[gpui::test]
fn an_answer_given_up_on_has_ways_on(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            "```sql\nSELECT carrier FROM sales.refunds\n```".to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
    let (shell, sent, cx) = shop_answered(
        "sqz_window_gave_up",
        sequelizer_engine::AiAccess::SuggestOnly,
        reply,
        cx,
    );
    shell.update_in(cx, Shell::open_converse);
    asks(&shell, "How much sales?", cx);
    until(cx, "the ways on", |cx| {
        cx.debug_bounds("ask-again").is_some()
    });
    let tries = |sent: &std::sync::Mutex<Vec<String>>| {
        let sent = sent.lock().unwrap();
        sent.iter()
            .filter(|asked| asked.contains("careful data analyst"))
            .count()
    };
    assert_eq!(tries(&sent), 4);

    click("ask-again", cx);
    until(cx, "four more tries", |cx| {
        tries(&sent) == 8 && cx.debug_bounds("ask-again").is_some()
    });
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    click("ask-reword", cx);
    until(cx, "the question in the box", |cx| {
        assistant.read_with(cx, |a, _| a.editing())
    });
    click("ask-tried", cx);
    until(cx, "the query to put right", |cx| {
        shell.read_with(cx, |shell, cx| {
            shell
                .tabs
                .iter()
                .any(|tab| tab.editor.read(cx).text().contains("SELECT carrier"))
        })
    });
}

/// A guessed word is said beside the answer; agreeing asks and runs
/// nothing again, and the next question reads the word that way.
#[gpui::test]
fn a_guess_agreed_with_is_kept_and_not_made_again(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_converse_guess", cx);
    asks(&shell, "How much sales?", cx);
    until(cx, "the guess", |cx| cx.debug_bounds("guess-yes").is_some());
    let before = sent.lock().unwrap().len();
    click("guess-yes", cx);
    until(cx, "the word kept", |cx| {
        let meaning = shell.read_with(cx, |s, _| Entity::clone(&s.meaning.as_ref().unwrap().view));
        meaning.read_with(cx, |meaning, _| meaning.knows_word("Sales"))
    });
    assert!(cx.debug_bounds("guess-yes").is_none());
    assert_eq!(sent.lock().unwrap().len(), before);

    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, super::assistant::Assistant::forget);
    asks(&shell, "How much sales?", cx);
    until(cx, "the second answer", |cx| {
        sent.lock().unwrap().len() > before && assistant.read_with(cx, |a, _| !a.busy())
    });
    assert!(
        sent.lock().unwrap().last().unwrap().contains("- Sales: "),
        "the word goes with the next question"
    );
    assert!(
        cx.debug_bounds("guess-yes").is_none(),
        "a term, not a guess"
    );
}

/// A value nobody has answers the question: said with what there is, and
/// a model is never told that; the person may mean something else by it.
#[gpui::test]
fn a_value_nobody_has_is_the_answer(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_converse_none", cx);
    asks(&shell, "How many orders from Norway?", cx);
    until(cx, "why there are none", |cx| {
        cx.debug_bounds("ask-next-0").is_some()
    });
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert_eq!(
        assistant.read_with(cx, |a, _| a.first_nothing()),
        Some((
            "None, because **nothing in orders has note “Norway”**.".to_owned(),
            vec![Box::from("How many orders from marker-zq?")]
        ))
    );
    assert!(
        sent.lock()
            .unwrap()
            .iter()
            .all(|asked| !asked.contains("marker-zq")),
        "what is there instead stays on this Mac"
    );
    assert!(cx.debug_bounds("converse-made-0").is_none(), "no query");

    click("ask-mean-other", cx);
    assert!(cx.debug_bounds("ask-next-0").is_none());
    assert_eq!(assistant.read_with(cx, |a, _| a.first_nothing()), None);
}

/// Shows the Meaning tab of the table just opened.
fn show_meaning(cx: &mut VisualTestContext) {
    until(cx, "the table's tabs", |cx| {
        cx.debug_bounds("sub-Meaning").is_some()
    });
    click("sub-Meaning", cx);
}

/// A view says what its columns mean as a table does, by hand too, and is
/// asked about; a plain view's columns can't be marked personal, since
/// that is said on the table they come from.
#[gpui::test]
fn a_view_has_what_is_known_of_it(cx: &mut TestAppContext) {
    let name = "sqz_window_view_meaning";
    let (shell, _sent, cx) = shop_window(name, sequelizer_engine::AiAccess::Read, cx);
    let io = cx.read(|cx| open(cx.global::<Io>(), name));
    let sql = "CREATE VIEW sales.by_status AS SELECT status, count(*) AS n \
               FROM sales.refunds GROUP BY 1";
    wait(io.run(sql, 1)).unwrap();
    click("refresh-explorer", cx);
    let view = Name::new("sales", "by_status");
    until(cx, "the view in the catalog", |cx| {
        shell.read_with(cx, |s, cx| {
            let catalog = s.explorer.read(cx).shared_catalog();
            catalog.is_some_and(|catalog| catalog.get(&view).is_some())
        })
    });
    cx.update(|window, cx| shell.update(cx, |s, cx| s.show_meaning_of(&view, window, cx)));
    until(cx, "its lines", |cx| {
        cx.debug_bounds("meaning-column-0").is_some()
    });
    click("meaning-column-0", cx);
    until(cx, "the line to change", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
    assert!(cx.debug_bounds("meaning-personal-0").is_none());
    cx.simulate_input("Where the refund is");
    click("meaning-edit-keep", cx);
    until(cx, "it kept", |cx| {
        shell.read_with(cx, |s, cx| {
            let meaning = s.meaning.as_ref().unwrap().view.read(cx);
            meaning.used_here(&view).is_some_and(|(_, facts, _)| {
                let said = facts.column("status").and_then(|c| c.means.as_ref());
                said.is_some_and(|means| means.as_str() == "Where the refund is")
            })
        })
    });
    click("object-ask", cx);
    shell.read_with(cx, |s, _| assert!(s.converse_shown()));
}

/// Turns AI on or off for the window's connection, as its switch does.
fn turn_ai(shell: &Entity<Shell>, on: bool, cx: &mut VisualTestContext) {
    let saved = shell.read_with(cx, |s, _| s.saved.clone().unwrap());
    let id = saved.id;
    cx.update(|_, cx| crate::ai_switch::turn_connection(saved, on, cx));
    until(cx, "it kept", |cx| {
        let asking = cx.read(|cx| cx.global::<Local>().ask(|store| store.ai_switches()));
        wait(asking).unwrap().unwrap().on(Some(id)) == on
            && cx.read(|cx| crate::ai_switch::on(Some(id), cx)) == on
    });
    cx.run_until_parked();
}

/// AI turned off in the middle of an answer: the answer ends, everything
/// of the AI's goes from the window, its keys do nothing and nothing is
/// sent, whoever asks. What people write still works, and turned on again
/// the conversation is where it was.
#[gpui::test]
fn ai_turned_off_takes_all_of_it_from_the_window(cx: &mut TestAppContext) {
    const ITS: [&str; 2] = ["rail-converse", "ask-about-query"];
    let (shell, sent, cx) = shop_converse("sqz_window_ai_off", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    asks(&shell, "Which refunds look odd?", cx);
    until(cx, "an answer", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    let before = sent.lock().unwrap().len();
    assert!(before > 0);
    assistant.update(cx, |a, cx| a.answer_never("Count the orders slowly", cx));
    let asked = assistant.read_with(cx, |a, _| a.asked_count());

    turn_ai(&shell, false, cx);
    shell.read_with(cx, |shell, _| assert!(!shell.converse_shown()));
    assert!(assistant.read_with(cx, |a, _| !a.busy()));
    for its in ITS {
        assert!(cx.debug_bounds(its).is_none(), "{its} is still there");
    }
    cx.dispatch_action(super::EditWithAi);
    cx.dispatch_action(super::ShowConverse);
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.editing.is_none() && !shell.converse_shown());
    });

    // Past the buttons: the question itself is refused.
    asks(&shell, "Which orders look odd?", cx);
    until(cx, "it refused", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    assert!(checked(&assistant, "SELECT 1", cx).is_err());

    // A table's meaning is still written by hand.
    let table = sequelizer_engine::ObjectKind::Table;
    shell.update_in(cx, |shell, window, cx| {
        shell.open_object("sales", "refunds", table, true, true, window, cx);
    });
    show_meaning(cx);
    until(cx, "the lines", |cx| {
        cx.debug_bounds("meaning-column-3").is_some()
    });
    assert!(cx.debug_bounds("table-describe").is_none());
    assert!(cx.debug_bounds("meaning-telling").is_none());
    click("meaning-column-3", cx);
    until(cx, "the line's dialog", |cx| {
        cx.debug_bounds("meaning-edit-keep").is_some()
    });
    cx.simulate_input("Paid back");
    click("meaning-edit-keep", cx);
    let refunds = Name::new("sales", "refunds");
    until(cx, "it kept", |cx| {
        kept(&shell, &refunds, cx).0.column("amount").is_some()
    });
    assert_eq!(sent.lock().unwrap().len(), before, "nothing was sent");

    turn_ai(&shell, true, cx);
    until(cx, "Converse back", |cx| {
        cx.debug_bounds("rail-converse").is_some()
    });
    until(cx, "Converse", |cx| {
        cx.debug_bounds("rail-converse").is_some()
    });
    click("rail-converse", cx);
    assert!(assistant.read_with(cx, |a, _| a.asked_count()) >= asked);
    asks(&shell, "Which refunds look odd?", cx);
    until(cx, "an answer again", |cx| {
        sent.lock().unwrap().len() > before && assistant.read_with(cx, |a, _| !a.busy())
    });
}

/// A description under way ends with it, keeping what is done, and the
/// database's page offers none until it is on again.
#[gpui::test]
fn ai_turned_off_ends_a_description(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, sent, cx) = shop_window("sqz_window_ai_off_describe", access, cx);
    click("meaning-start", cx);
    let runs = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let meaning = shell.meaning.as_ref().unwrap().view.read(cx);
            meaning.progress().is_some()
        })
    };
    assert!(runs(cx));
    turn_ai(&shell, false, cx);
    assert!(!runs(cx));
    let then = sent.lock().unwrap().len();
    assert!(then < 3, "it hadn't finished");
    for its in ["page-ask", "page-describe", "page-describe-again"] {
        assert!(cx.debug_bounds(its).is_none(), "{its} is still there");
    }
    std::thread::sleep(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(
        sent.lock().unwrap().len() <= then + 1,
        "only what was asked"
    );
    turn_ai(&shell, true, cx);
    until(cx, "asking about it back", |cx| {
        cx.debug_bounds("page-ask").is_some()
    });
}

/// Turned off from Converse's own settings, once it is meant.
#[gpui::test]
fn ai_is_turned_off_from_converses_settings(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_ai_off_converse", cx);
    let id = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().id);
    let converse = shell.read_with(cx, |s, _| Entity::clone(&s.converse.view));
    let place = shell.read_with(cx, |s, cx| s.assistant.read(cx).place().cloned());
    let controls = converse.read_with(cx, |c, _| Entity::clone(c.controls()));
    controls.update(cx, |controls, cx| controls.toggle(place.as_ref(), cx));
    until(cx, "the settings", |cx| {
        cx.debug_bounds("controls-off").is_some()
    });
    click("controls-off", cx);
    assert!(
        cx.read(|cx| crate::ai_switch::on(Some(id), cx)),
        "asked first"
    );
    click("controls-turn-off", cx);
    assert!(cx.read(|cx| crate::ai_switch::is_off(Some(id), cx)));
    until(cx, "Converse gone", |cx| {
        cx.debug_bounds("rail-converse").is_none()
    });
    let log = wait(cx.read(|cx| {
        cx.global::<Local>().ask(|store| {
            let name = "sqz_window_ai_off_converse";
            let scope = Scope {
                connection: name,
                database: name,
            };
            store.audit_log(scope, 1).unwrap()
        })
    }))
    .unwrap();
    assert!(log[0].sql.starts_with("-- AI on") && log[0].sql.ends_with("off"));
}

/// What changed is found on coming back to the window and once a
/// transaction that changed the structure is over, marked in the list, told
/// on its page, and only what is new is described.
#[gpui::test]
fn what_changed_is_told_and_only_what_is_new_is_described(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_changed";
    let access = sequelizer_engine::AiAccess::SuggestOnly;
    let (shell, sent, cx) = shop_window(NAME, access, cx);
    let words =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, cx| s.changed.read(cx).unseen_words());
    assert_eq!(words(cx), None, "nothing to compare the first read with");

    // Someone else adds a column; the person comes back to the window.
    let other = cx.read(|cx| open(cx.global::<Io>(), NAME));
    wait(other.run("ALTER TABLE sales.orders ADD COLUMN gift boolean", 1)).unwrap();
    shell.update(cx, |shell, cx| {
        shell.look.age();
        shell.look_again(cx);
    });
    until(cx, "the change", |cx| words(cx).is_some());
    assert_eq!(words(cx).as_deref(), Some("1 change"));

    // A table made here in a transaction: read once that is over.
    let run = |sql: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.new_tab("", window, cx);
                shell.run_own(sql, cx);
            });
        });
        until(cx, sql, |cx| {
            shell.read_with(cx, |s, _| s.tabs.iter().all(|t| t.running.is_none()))
        });
    };
    run("BEGIN", cx);
    until(cx, "the transaction", |cx| {
        shell.read_with(cx, |s, _| s.txn.state().is_open())
    });
    run("CREATE TABLE sales.gift_cards (id int, code text)", cx);
    assert_eq!(words(cx).as_deref(), Some("1 change"), "not in yet");
    run("COMMIT", cx);
    until(cx, "both changes", |cx| {
        words(cx).as_deref() == Some("2 changes")
    });
    shell.read_with(cx, |s, cx| {
        assert!(s.changed.read(cx).is_new("sales", "gift_cards"));
        assert!(!s.changed.read(cx).is_new("sales", "orders"));
    });

    click("rail-explorer", cx);
    until(cx, "the list's foot", |cx| {
        cx.debug_bounds("whats-changed").is_some()
    });
    click("whats-changed", cx);
    until(cx, "the page", |cx| {
        cx.debug_bounds("changed-act-1").is_some()
    });
    assert_eq!(words(cx), None, "seen");
    let unseen = wait(cx.read(|cx| {
        cx.global::<Local>().ask(|store| {
            let scope = Scope {
                connection: NAME,
                database: NAME,
            };
            store.unseen_changes(scope).unwrap()
        })
    }));
    assert_eq!(unseen, Some(None), "in the next window too");

    // Only the two tables with something new, not the whole database.
    until(cx, "Describe what's new", |cx| {
        cx.debug_bounds("changed-describe").is_some()
    });
    let before = sent.lock().unwrap().len();
    click("changed-describe", cx);
    until(cx, "it described", |cx| {
        shell.read_with(cx, |s, cx| {
            let meaning = s.meaning.as_ref().unwrap().view.read(cx);
            meaning.progress().is_none()
                && meaning
                    .facts_of(&Name::new("sales", "gift_cards"))
                    .is_some()
        })
    });
    let asked = sent.lock().unwrap().split_off(before);
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().any(|a| a.contains("about sales.gift_cards")));
    assert!(asked.iter().any(|a| a.contains("about sales.orders")));
    assert!(cx.debug_bounds("changed-describe").is_none());

    cx.update(|window, _| window.remove_window());
    drop(other);
}

/// An answer's link to a column opens its table there, says which
/// conversation it came from, and leads back to that one even when
/// another has been opened since.
#[gpui::test]
fn a_tab_opened_from_a_conversation_leads_back_to_it(cx: &mut TestAppContext) {
    use sequelizer_context::Place as To;
    let (shell, _sent, cx) = shop_converse("sqz_window_came", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    asks(&shell, "status 9 are tests, they shouldn't count", cx);
    until(cx, "the conversation kept", |cx| {
        assistant.read_with(cx, |a, _| a.thread().is_some())
    });
    let thread = assistant.read_with(cx, |a, _| a.thread());

    // Only a column that is there; a table still opens as itself.
    let going = |place: &str, cx: &VisualTestContext| {
        assistant.read_with(cx, |a, _| a.going(To::Table(place)))
    };
    assert_eq!(going("sales.refunds.nothing", cx), None);
    assert!(matches!(
        going("sales.refunds", cx),
        Some(super::assistant::Going::Table { column: None, .. })
    ));
    let there = going("sales.refunds.amount", cx).unwrap();
    assistant.update(cx, |_, cx| {
        cx.emit(super::assistant::AssistantEvent::Go(there));
    });
    until(cx, "the table, its columns read", |cx| {
        cx.debug_bounds("came-from").is_some() && cx.debug_bounds("col-means").is_some()
    });
    assert!(!shell.read_with(cx, |s, _| s.converse_shown()));

    // Another tab came from nowhere.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("came-from").is_none());
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let back = s.tabs.iter().position(|tab| tab.came.is_some()).unwrap();
            s.show_tab(back, window, cx);
            // A new conversation meanwhile.
            s.assistant.update(cx, super::Assistant::forget);
        });
    });
    cx.run_until_parked();
    click("came-back", cx);
    until(cx, "that conversation", |cx| {
        assistant.read_with(cx, |a, _| a.thread() == thread)
            && shell.read_with(cx, |s, _| s.converse_shown())
    });
    // The sections it can lead to say so too, and lead back.
    // By the bar's button and by ⌘[ alike.
    let pages = [
        (To::Monitor, "monitor", false),
        (To::Monitor, "monitor", true),
        (To::Optimise, "optimise", false),
        (To::Optimise, "optimise", true),
        (To::Table("sales.refunds"), "a table", true),
    ];
    for (place, page, by_key) in pages {
        let there = assistant.read_with(cx, |a, _| a.going(place)).unwrap();
        assistant.update(cx, |_, cx| {
            cx.emit(super::assistant::AssistantEvent::Go(there));
        });
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |s, _| s.converse_shown()), "{page}");
        if by_key {
            cx.dispatch_action(super::GoBack);
            cx.run_until_parked();
        } else {
            // The page before stays until this one has something to show.
            until(cx, page, |cx| cx.debug_bounds("came-back").is_some());
            click("came-back", cx);
        }
        assert!(shell.read_with(cx, |s, _| s.converse_shown()), "{page}");
    }
    // Gone back once: the bar has said what it had to.
    assert!(shell.read_with(cx, |s, _| s.tabs.iter().all(|tab| tab.came.is_none())));

    // A tab nothing opened leads back to where the person was, and forward
    // again; ⌘N, from a tab, is a new one.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    cx.run_until_parked();
    cx.dispatch_action(super::GoBack);
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
    cx.dispatch_action(super::GoForward);
    cx.run_until_parked();
    assert!(!shell.read_with(cx, |s, _| s.converse_shown()));
    cx.dispatch_action(super::NewConversation);
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
    assert_eq!(assistant.read_with(cx, |a, _| a.thread()), None);
}

/// SQL typed where a question goes runs as it is; opened in Query and
/// changed there, it goes back as a turn of its own; another day its
/// words are there and its rows are read again. No value in it reaches a
/// model.
#[gpui::test]
fn a_persons_own_sql_runs_in_a_conversation_and_comes_back_changed(cx: &mut TestAppContext) {
    cx.update(crate::editor::bind_keys);
    let (shell, sent, cx) = shop_converse("sqz_window_own", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    asks(
        &shell,
        "SELECT id, amount\nFROM sales.refunds\nWHERE order_id <> 987654",
        cx,
    );
    until(cx, "its rows, and Open in Query", |cx| {
        assistant.read_with(cx, |a, _| !a.busy() && a.thread().is_some())
            && cx.debug_bounds("ask-open-0").is_some()
    });
    click("ask-open-0", cx);
    until(cx, "the query's tab", |cx| {
        cx.debug_bounds("came-from").is_some()
    });
    assert!(
        cx.debug_bounds("came-send").is_none(),
        "nothing changed yet"
    );

    shell.update_in(cx, |s, window, cx| {
        let editor = Entity::clone(&s.tabs[s.active].editor);
        gpui::Focusable::focus_handle(editor.read(cx), cx).focus(window, cx);
    });
    cx.simulate_keystrokes("cmd-down enter");
    cx.simulate_input("AND status = 9");
    until(cx, "the way to send it", |cx| {
        cx.debug_bounds("came-send").is_some()
    });
    click("came-send", cx);
    until(cx, "the changed query's rows", |cx| {
        assistant.read_with(cx, |a, _| !a.busy()) && cx.debug_bounds("ask-face-1-SQL").is_some()
    });
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));

    // A change to data is shown, not run.
    asks(&shell, "DELETE FROM sales.refunds WHERE id = 1", cx);
    until(cx, "it refused", |cx| {
        assistant.read_with(cx, |a, _| !a.busy()) && cx.debug_bounds("ask-open-2").is_some()
    });
    assert!(cx.debug_bounds("ask-run").is_none());

    {
        let sent = sent.lock().unwrap();
        assert!(!sent.iter().any(|asked| asked.contains("987654")));
        assert!(!sent.iter().any(|asked| asked.contains("DELETE FROM")));
    }

    let thread = assistant.read_with(cx, |a, _| a.thread()).unwrap();
    let kept = cx.read(|cx| {
        cx.global::<Local>()
            .ask(move |store| store.thread(thread).unwrap())
    });
    let kept = wait(kept).unwrap();
    assert_eq!(kept.len(), 3);
    let queries: Vec<_> = kept.iter().map(|t| t.query.as_ref().unwrap()).collect();
    assert_eq!(queries[0].whose, sequelizer_store::Whose::Typed);
    assert_eq!(queries[1].whose, sequelizer_store::Whose::Changed);
    assert!(queries[1].sql.contains("AND status = 9"));
    assert!(queries[2].read_at.is_none(), "never run");
    let before = sent.lock().unwrap().len();

    assistant.update(cx, |a, cx| {
        a.forget(cx);
        a.open_thread(thread, cx);
    });
    until(cx, "the conversation from before, its rows with it", |cx| {
        cx.debug_bounds("ask-face-0-Rows").is_some()
    });
    let shown = assistant.read_with(cx, |a, _| a.answered_rows(0));
    assert_ne!(shown.len(), 0);
    assert!(
        cx.debug_bounds("converse-again").is_none() && cx.debug_bounds("ask-again-0").is_none(),
        "read a moment ago: nothing to say of their age"
    );
    assert_eq!(sent.lock().unwrap().len(), before, "nothing was sent");
}

/// An answer's rows and its chart are there when its conversation is opened
/// again, however long after: it then says how old they are, and Refresh
/// reads them as the person, with no model asked.
#[gpui::test]
fn a_chart_is_kept_says_its_age_and_is_read_again(cx: &mut TestAppContext) {
    use sequelizer_engine::chart::Chart;
    let (shell, sent, cx) = shop_converse("sqz_window_aged", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    asks(
        &shell,
        "SELECT * FROM (VALUES ('Damaged', 5), ('Late', 2)) v (reason, refunds)",
        cx,
    );
    until(cx, "its rows, kept", |cx| {
        assistant.read_with(cx, |a, _| !a.busy() && a.thread().is_some())
            && cx.debug_bounds("ask-charts-0").is_some()
    });
    for (at, sql) in [(1, "SELECT 20 + 2"), (2, "SELECT 30 + 3")] {
        asks(&shell, sql, cx);
        until(cx, "the next", |cx| {
            assistant.read_with(cx, |a, _| !a.busy() && !a.answered_rows(at).is_empty())
        });
    }
    assistant.update(cx, |a, cx| a.draw_as(0, Chart::Share, cx));
    let thread = assistant.read_with(cx, |a, _| a.thread()).unwrap();
    let asked = sent.lock().unwrap().len();

    // As if read two weeks ago, when there were fewer.
    let aged = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            for (at, (row, mut turn)) in store.thread_rows(thread).unwrap().into_iter().enumerate()
            {
                let query = turn.query.as_mut().unwrap();
                let weeks = Duration::from_hours(14 * 24);
                query.read_at = Some(std::time::SystemTime::now() - weeks);
                if at == 0 {
                    assert_eq!(query.chart.as_deref(), Some("share"));
                    let kept = query.rows.as_ref().unwrap();
                    let (columns, rows) = (kept.columns(), kept.rows());
                    query.rows = sequelizer_store::ThreadRows::pack(&columns, &rows[..1], &[]);
                }
                assert!(store.replace_thread_turn(row, &turn).unwrap());
            }
        })
    });
    wait(aged).unwrap();
    assistant.update(cx, |a, cx| {
        a.forget(cx);
        a.open_thread(thread, cx);
    });
    until(cx, "its rows", |cx| {
        assistant.read_with(cx, |a, _| !a.answered_rows(0).is_empty())
    });
    // Tall enough for all three.
    cx.simulate_resize(gpui::size(gpui::px(1_200.), gpui::px(2_400.)));
    until(cx, "that they are old, and one press for all", |cx| {
        cx.debug_bounds("ask-age-0").is_some() && cx.debug_bounds("converse-again").is_some()
    });
    let rows = |cx: &VisualTestContext| assistant.read_with(cx, |a, _| a.answered_rows(0).len());
    assert_eq!(rows(cx), 1, "as they were then");
    click("ask-again-0", cx);
    until(cx, "them from now", |cx| {
        rows(cx) == 2 && cx.debug_bounds("ask-age-0").is_none()
    });
    click("converse-again", cx);
    until(cx, "the rest too", |cx| {
        !assistant.read_with(cx, |a, _| a.busy())
            && ["ask-age-1", "ask-age-2", "converse-again"]
                .iter()
                .all(|at| cx.debug_bounds(at).is_none())
    });
    assert_eq!(
        assistant.read_with(cx, |a, _| a.drawn(0)),
        Some(Chart::Share)
    );
    assert_eq!(sent.lock().unwrap().len(), asked, "no model was asked");

    // What was read stays for the next time.
    let kept = cx.read(|cx| {
        cx.global::<Local>()
            .ask(move |store| store.thread(thread).unwrap().remove(0))
    });
    let query = wait(kept).unwrap().query.unwrap();
    assert_eq!(query.rows.unwrap().rows().len(), 2);
    assert!(query.read_at.unwrap().elapsed().unwrap().as_secs() < 60);
}

/// The model says which chart shows its answer best, and that is the one
/// drawn, not the bars its rows would get by themselves.
#[gpui::test]
fn the_chart_the_model_picked_is_drawn(cx: &mut TestAppContext) {
    let (shell, _, cx) = shop_converse("sqz_window_picked", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    asks(&shell, "Each order's share of refunds", cx);
    until(cx, "its query", |cx| cx.debug_bounds("ask-run").is_some());
    click("ask-run", cx);
    until(cx, "its rows", |cx| {
        assistant.read_with(cx, |a, _| !a.busy() && !a.answered_rows(0).is_empty())
    });
    assert_eq!(
        assistant.read_with(cx, |a, _| a.drawn(0)),
        Some(sequelizer_engine::chart::Chart::Share)
    );
}

/// A conversation is shown as text and copied, whole enough to look into,
/// without a value or where it is from until the person says with.
#[gpui::test]
fn a_conversation_is_copied_for_debugging(cx: &mut TestAppContext) {
    let (shell, _, cx) = shop_converse("sqz_window_debugging", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    cx.dispatch_action(super::CopyConversation);
    assert!(
        cx.debug_bounds("debug-sheet").is_none(),
        "nothing asked yet"
    );
    asks(&shell, "Each order's share of refunds", cx);
    until(cx, "its query", |cx| cx.debug_bounds("ask-run").is_some());
    click("ask-run", cx);
    until(cx, "its rows", |cx| {
        assistant.read_with(cx, |a, _| !a.busy() && !a.answered_rows(0).is_empty())
    });

    let mut copied = |with: bool| {
        // From ⌘K, which leaves the page it was opened over where it is.
        cx.dispatch_action(super::Commands);
        cx.simulate_input("Copy the conversation");
        cx.simulate_keystrokes("enter");
        until(cx, "the sheet", |cx| {
            cx.debug_bounds("debug-copy").is_some()
        });
        if with {
            click("debug-values-1", cx);
        }
        click("debug-copy", cx);
        assert!(cx.debug_bounds("debug-sheet").is_none());
        assert!(cx.debug_bounds("ask-charts-0").is_some(), "still here");
        cx.read_from_clipboard().unwrap().text().unwrap()
    };
    let without = copied(false);
    for said in [
        "Each order's share of refunds",
        "PostgreSQL 1",
        "lmstudio/none",
        "### Request 1.1",
        "careful data analyst",
        "chart: share",
        "SELECT '\u{2026}' || order_id AS name, amount FROM sales.refunds WHERE order_id < #",
        "asked for as share",
        "columns: name, amount",
    ] {
        assert!(without.contains(said), "{said} isn't in:\n{without}");
    }
    for hidden in ["Order 1", "1.5", "127.0.0.1", "marker-zq"] {
        assert!(!without.contains(hidden), "{hidden} is in:\n{without}");
    }
    let with = copied(true);
    assert!(with.contains("Order 1") && with.contains("order_id < 5"));
    assert!(!with.contains("127.0.0.1"));
}

/// What ⌘K does acts on the page it was opened over; what is a tab's
/// shows the tab, and never works on one out of sight.
#[gpui::test]
fn a_command_keeps_the_page_unless_it_is_a_tabs(cx: &mut TestAppContext) {
    let (shell, _, cx) = shop_converse("sqz_window_command_page", cx);
    for (command, stays) in [
        ("Switch light or dark", true),
        ("Edit the statement with the AI", false),
        ("Save it under a new name", false),
        ("Comment or uncomment", false),
    ] {
        shell.update_in(cx, Shell::open_converse);
        cx.run_until_parked();
        cx.dispatch_action(super::Commands);
        cx.simulate_input(command);
        cx.simulate_keystrokes("enter");
        let here = shell.read_with(cx, |s, _| s.converse_shown());
        assert_eq!(here, stays, "{command}");
    }
}

/// SQL sent while the tables are still being read waits for them, and is
/// then run as SQL: what it names is known only once they are.
#[gpui::test]
fn sql_sent_before_the_tables_are_read_is_still_sql(cx: &mut TestAppContext) {
    let access = sequelizer_engine::AiAccess::Read;
    let (shell, sent, cx) = shop_window("sqz_window_own_early", access, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let catalog = assistant.update(cx, |a, _| a.unread_tables());
    asks(&shell, "select id from sales.refunds", cx);
    cx.run_until_parked();
    assert!(sent.lock().unwrap().is_empty(), "it waits");
    assistant.update(cx, |a, cx| a.set_catalog(catalog, cx));
    until(cx, "it run and kept", |cx| {
        assistant.read_with(cx, |a, _| !a.busy() && a.thread().is_some())
    });
    let thread = assistant.read_with(cx, |a, _| a.thread()).unwrap();
    let kept = cx.read(|cx| {
        cx.global::<Local>()
            .ask(move |store| store.thread(thread).unwrap())
    });
    let query = wait(kept).unwrap().remove(0).query.unwrap();
    assert_eq!(query.whose, sequelizer_store::Whose::Typed);
    assert!(query.read_at.is_some());
}

/// A query's rows leave the app whole: a few as they are held, many or
/// long ones read again from the server, as a file that takes its place
/// only once complete; and the query goes along when it is asked about.
#[gpui::test]
fn a_querys_rows_are_exported_whole_and_it_can_be_asked_about(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_export", cx);
    let runs = |sql: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.show_tab(s.active, window, cx);
                s.new_tab(sql, window, cx);
            });
        });
        cx.run_until_parked();
        click("run", cx);
        until(cx, "its rows", |cx| {
            shell.read_with(cx, |s, cx| {
                s.active_tab().is_some_and(|tab| {
                    tab.running.is_none() && tab.shown().read(cx).columns().is_some()
                })
            })
        });
        cx.run_until_parked();
    };
    let folder = std::env::temp_dir().join(format!("sqz-export-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let saved = |name: &str, cx: &mut VisualTestContext| {
        let place = folder.join(name);
        let export = shell.read_with(cx, |s, _| Entity::clone(&s.exporting.as_ref().unwrap().0));
        export.update(cx, |export, cx| export.write(place.clone(), cx));
        until(cx, "the file", |cx| {
            export.read_with(cx, |export, _| export.is_settled())
        });
        export.read_with(cx, |export, _| assert_eq!(export.failed(), None));
        std::fs::read(place).unwrap()
    };

    // A new tab has nothing under it but where the rows will be.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("", window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("export-open").is_none());

    // Two rows, held whole.
    runs("SELECT n, 'a, b' AS words FROM generate_series(1, 2) n", cx);
    click("export-open", cx);
    let text = String::from_utf8(saved("few.csv", cx)).unwrap();
    assert_eq!(text, "n,words\n1,\"a, b\"\n2,\"a, b\"\n");
    click("export-cancel", cx);
    assert!(shell.read_with(cx, |s, _| s.exporting.is_none()));

    // Long values, cut in the grid, and more rows than a page.
    runs(
        "SELECT n, repeat('x', 5000) AS doc FROM generate_series(1, 900) n",
        cx,
    );
    click("export-open", cx);
    let text = String::from_utf8(saved("many.csv", cx)).unwrap();
    assert_eq!(text.lines().count(), 901);
    assert_eq!(text.lines().last().unwrap().len(), "900,".len() + 5_000);
    click("export-xlsx", cx);
    let book = saved("many.xlsx", cx);
    assert!(book.starts_with(b"PK") && book.len() > 900 * 5_000);
    let left: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
    assert_eq!(left.len(), 3, "nothing unfinished is left: {left:?}");
    click("export-cancel", cx);

    // Asked about, its SQL goes along until it is taken off.
    click("ask-about-query", cx);
    let about = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let about = s.assistant.read(cx).about_next();
            about.map(|about| about.sql.to_string())
        })
    };
    assert!(about(cx).unwrap().starts_with("SELECT n, repeat"));
    let name = shell.read_with(cx, |s, _| s.active_tab().unwrap().name());
    assert_eq!(name, "Query 3");
    click("detach-Query 3", cx);
    assert_eq!(about(cx), None);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// A statement the login may not run says who it is, whose the table is,
/// and hands over the SQL for them.
#[gpui::test]
fn a_statement_not_allowed_says_who_could_run_it(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_refused", cx);
    let sql = "GRANT USAGE ON SCHEMA sales TO pg_monitor; SET ROLE pg_monitor;
        COMMENT ON TABLE sales.refunds IS 'x'";
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.show_tab(s.active, window, cx);
            s.new_tab(sql, window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let editor = Entity::clone(&s.active_tab().unwrap().editor);
            editor.update(cx, |editor, cx| editor.run_all(cx));
            window.refresh();
        });
    });
    until(cx, "the refusal", |cx| {
        cx.debug_bounds("not-allowed").is_some()
    });
    let grid = shell.read_with(cx, |s, _| Entity::clone(s.active_tab().unwrap().shown()));
    until(cx, "whose it is", |cx| {
        grid.read_with(cx, |grid, _| grid.owner().is_some())
    });
    click("copy-refused", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some("COMMENT ON TABLE sales.refunds IS 'x'")
    );
}
