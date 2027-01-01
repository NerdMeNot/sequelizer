//! The window goes to another database of the same server, or its
//! connection comes back: every section follows, and nothing that is still
//! about the same database is lost.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;

use super::converse::{runs_reads, settled};
use super::{asks, click, open, shop_converse, until, wait};
use crate::db::Connection;
use crate::io::Io;
use crate::shell::questions::reader::Reader;
use crate::shell::{Login, Shell};

/// Another shop beside `name`'s, where sales are another figure.
fn another_shop(name: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let admin = open(cx.global::<Io>(), "postgres");
        for sql in [
            format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name}"),
        ] {
            wait(admin.run(&sql, 1)).unwrap();
        }
        let setup = open(cx.global::<Io>(), name);
        for sql in [
            "CREATE SCHEMA sales",
            "CREATE TABLE sales.refunds (id int PRIMARY KEY, order_id int, status int, \
             amount numeric)",
            "INSERT INTO sales.refunds VALUES (1, 1, 1, 777001)",
        ] {
            wait(setup.run(sql, 1)).unwrap();
        }
    });
}

fn switch(shell: &Entity<Shell>, database: &'static str, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.change_database(database, Login::AsOpen, window, cx);
    });
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the other database", |cx| {
        let there = shell.read_with(cx, |s, _| {
            let connection = s.link.connection();
            connection.is_some_and(|c| c.database() == database)
        });
        there && assistant.read_with(cx, |a, _| !a.reading_tables())
    });
}

/// Which database the questions' session is on, as the server says.
fn read_where(
    reader: &Entity<Reader>,
    cx: &mut VisualTestContext,
) -> gpui::Task<Result<String, String>> {
    let reader = reader.downgrade();
    cx.update(|_, cx| {
        cx.spawn(async move |cx| {
            let read = Reader::read(&reader, "SELECT current_database()", 1, cx).await;
            read.map(|(_, page)| format!("{page:?}"))
                .map_err(|why| why.to_string())
        })
    })
}

/// Questions, dashboards, the AI and Optimise's trials each have a session
/// of their own: all of them read the database the window went to, where
/// they went on reading the one it was saved on, without a word.
#[gpui::test]
fn every_section_reads_the_database_the_window_went_to(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_switch";
    const OTHER: &str = "sqz_window_switch_other";
    let (shell, sent, cx) = shop_converse(NAME, cx);
    runs_reads(&shell, NAME, cx);
    another_shop(OTHER, cx);
    let reader = shell.read_with(cx, |s, _| s.questions.reader());

    // One still being opened for the database left never serves the next.
    let late = read_where(&reader, cx);
    cx.run_until_parked();
    switch(&shell, OTHER, cx);
    let now = read_where(&reader, cx);
    until(cx, "both to be over", |_| late.is_ready() && now.is_ready());
    let now = wait(now).unwrap();
    assert!(now.contains(OTHER), "{now}");

    let tried = shell.update(cx, |s, cx| {
        let view = &s.optimise.view;
        view.update(cx, |view, cx| view.tries_on(cx))
    });
    let tried = tried.unwrap();
    until(cx, "the trial's connection", |_| tried.is_ready());
    let tried = wait(tried).unwrap();
    assert_eq!(tried.database(), OTHER);

    asks(&shell, "How much sales is there?", cx);
    until(cx, "what the rows say", |_| {
        let sent = sent.lock().unwrap();
        sent.last()
            .is_some_and(|text| text.contains("Answer the question from these rows"))
    });
    settled(&shell, cx);
    let told = sent.lock().unwrap().last().unwrap().clone();
    assert!(told.contains("777001"), "{told}");
}

/// Comparing with another environment is for the connection's own database:
/// on another, the same table there would be another database's.
#[gpui::test]
fn only_the_connections_own_database_is_compared(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_switch_compare";
    let (shell, _sent, cx) = shop_converse(NAME, cx);
    let compares = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| {
            let here = s.saved.clone().unwrap();
            let mut there = here.clone();
            there.id = here.id + 1;
            s.siblings = [here, there].into();
            s.new_tab("SELECT 1", window, cx);
            let before = s.tabs.len();
            s.compare_active(window, cx);
            s.tabs.len() > before
        })
    };
    assert!(compares(cx));
    switch(&shell, "postgres", cx);
    assert!(!compares(cx));
}

/// Completion, and what was asked about the connection's own tables, go
/// with the database left.
#[gpui::test]
fn nothing_read_of_the_database_left_stays(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_switch_left";
    let (shell, _sent, cx) = shop_converse(NAME, cx);
    assert!(shell.read_with(cx, |s, _| !s.source.catalog.tables().is_empty()));
    shell.update(cx, |s, cx| {
        assert!(s.on_its_own().is_some());
        s.switch_database("postgres", Login::AsOpen, cx);
    });
    until(cx, "the window to leave", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_none())
    });
    shell.read_with(cx, |s, _| {
        assert_eq!(s.source.catalog.tables().len(), 0);
        assert!(s.on_its_own().is_none());
        assert!(s.misfit.is_none() && s.group_suggestion.is_none());
    });
    until(cx, "the other database", |cx| {
        shell.read_with(cx, |s, _| s.link.connection().is_some())
    });
    assert!(shell.read_with(cx, |s, _| s.on_its_own().is_none()));
}

/// The connection drops and comes back to the same database: the
/// conversation is still there, where it was cleared.
#[gpui::test]
fn a_conversation_outlives_a_lost_connection(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_switch_back";
    let (shell, _sent, cx) = shop_converse(NAME, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |a, cx| {
        a.show_answer("Sales were 220.", AiAccess::Read, cx);
    });
    let turns = assistant.read_with(cx, |a, _| a.asked_count());
    assert!(turns > 0);
    let before = shell.read_with(cx, |s, _| s.link.connection().unwrap().clone());
    cx.update(|_, cx| {
        let admin = open(cx.global::<Io>(), "postgres");
        let ended = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{NAME}'"
        );
        wait(admin.run(&ended, 10)).unwrap();
    });
    until(cx, "it to be back", |cx| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        shell.read_with(cx, |s, _| {
            let now: Option<&Connection> = s.link.connection();
            now.is_some_and(|now| !now.is(&before) && !now.has_ended())
        })
    });
    assert_eq!(assistant.read_with(cx, |a, _| a.asked_count()), turns);
    // Another database is another matter.
    switch(&shell, "postgres", cx);
    assert_eq!(assistant.read_with(cx, |a, _| a.asked_count()), 0);
}

/// The list hidden in one section is hidden in all, however it was.
#[gpui::test]
fn the_list_is_hidden_everywhere_alike(cx: &mut TestAppContext) {
    let (_shell, _sent, cx) = shop_converse("sqz_window_switch_list", cx);
    click("rail-explorer", cx);
    click("rail-explorer", cx);
    click("rail-questions", cx);
    assert!(cx.debug_bounds("questions-list").is_none());
    click("rail-explorer", cx);
    click("rail-explorer", cx);
    click("rail-questions", cx);
    assert!(cx.debug_bounds("questions-list").is_some());
}
