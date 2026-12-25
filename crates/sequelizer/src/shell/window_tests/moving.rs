//! Going between a question, a query and a conversation, and back: nothing
//! is a dead end, and what is changed on the way goes back where it is from.

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::{asks, click, shop_converse, until};
use crate::shell::Shell;
use crate::shell::questions::Questions;
use crate::shell::sections::Section;

const LEAST: &str = "SELECT status, count(*) AS refunds FROM sales.refunds \
                     WHERE amount >= :least GROUP BY status";

fn questions(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Questions> {
    shell.read_with(cx, |s, _| Entity::clone(&s.questions.view))
}

fn at(shell: &Entity<Shell>, cx: &VisualTestContext) -> Section {
    shell.read_with(cx, |s, _| s.section())
}

fn key(keys: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn typed(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        let editor = s.tabs[s.active].editor.read(cx);
        editor.slice(0..usize::MAX).to_owned()
    })
}

/// As a person writes over what is there.
fn write(text: &str, cx: &mut VisualTestContext) {
    key("cmd-a", cx);
    cx.simulate_input(text);
    key("escape", cx);
}

/// Its SQL on the server's last answer: what the question asks now.
fn asks_now(view: &Entity<Questions>, id: i64, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, _| view.in_use(id).unwrap_or_default().to_owned())
}

#[gpui::test]
fn a_question_goes_to_a_query_and_its_change_comes_back(cx: &mut TestAppContext) {
    cx.update(crate::editor::bind_keys);
    let (shell, _sent, cx) = shop_converse("sqz_window_move_query", cx);
    let view = questions(&shell, cx);
    click("rail-questions", cx);
    super::dashboards::keep(&view, LEAST, "Refunds by status", cx);
    let id = view.read_with(cx, |view, _| view.all()[0].id);
    until(cx, "its page", |cx| {
        view.read_with(cx, |view, _| view.shown() == Some(id))
            && cx.debug_bounds("question-query").is_some()
    });

    // It opens with its filter filled in, as that question.
    view.update_in(cx, |view, window, cx| {
        view.dev_take("set", "least=15", window, cx);
    });
    cx.run_until_parked();
    until(cx, "its answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    click("question-query", cx);
    assert_eq!(at(&shell, cx), Section::Query);
    let sql = typed(&shell, cx);
    assert!(sql.contains("amount >= 15 GROUP BY"), "{sql}");
    let tabs = shell.read_with(cx, |s, _| s.tabs.len());
    // Its answer was being looked at: the rows are here without a press.
    until(cx, "its rows", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = &s.tabs[s.active];
            tab.running.is_none() && !tab.results.read(cx).is_empty()
        })
    });

    // Back, forward, and asked for again: the same tab.
    key("cmd-[", cx);
    assert_eq!(at(&shell, cx), Section::Questions);
    assert_eq!(view.read_with(cx, |view, _| view.shown()), Some(id));
    key("cmd-]", cx);
    assert_eq!(at(&shell, cx), Section::Query);
    click("go-back", cx);
    click("question-query", cx);
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs);

    // Changed there, it is the question's next version, its filter in place.
    write(&sql.replace("count(*)", "max(id)"), cx);
    click("save-question", cx);
    until(cx, "its new version", |cx| {
        asks_now(&view, id, cx).contains("max(id)")
    });
    assert!(asks_now(&view, id, cx).contains("amount >= :least"));
    assert_eq!(view.read_with(cx, |view, _| view.all().len()), 1);
    // The button leads there again.
    click("save-question", cx);
    assert_eq!(at(&shell, cx), Section::Questions);
}

/// On a protected environment nothing runs until the person runs it.
#[gpui::test]
fn a_protected_environment_waits_for_run(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_move_protected", cx);
    let view = questions(&shell, cx);
    click("rail-questions", cx);
    super::dashboards::keep(&view, LEAST, "Refunds by status", cx);
    until(cx, "its page", |cx| {
        cx.debug_bounds("question-query").is_some()
    });
    until(cx, "its answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    shell.update(cx, |s, cx| {
        let connection = s.link.connection().unwrap().clone();
        let mut saved = s.saved.clone().unwrap();
        saved.environment.protection = sequelizer_engine::Protection::Protected;
        let reader = s.questions.reader();
        reader.update(cx, |reader, _| reader.set_like(connection, Some(saved)));
    });
    click("question-query", cx);
    assert_eq!(at(&shell, cx), Section::Query);
    shell.read_with(cx, |s, cx| {
        let tab = &s.tabs[s.active];
        assert!(tab.running.is_none() && tab.results.read(cx).is_empty());
    });
}

#[gpui::test]
fn a_query_that_loses_a_filter_says_so_first(cx: &mut TestAppContext) {
    cx.update(crate::editor::bind_keys);
    let (shell, _sent, cx) = shop_converse("sqz_window_move_lose", cx);
    let view = questions(&shell, cx);
    click("rail-questions", cx);
    super::dashboards::keep(&view, LEAST, "Refunds by status", cx);
    let id = view.read_with(cx, |view, _| view.all()[0].id);
    until(cx, "its page", |cx| {
        cx.debug_bounds("question-query").is_some()
    });
    click("question-query", cx);
    write("SELECT count(*) FROM sales.refunds", cx);
    click("save-question", cx);
    until(cx, "to be asked", |cx| cx.has_pending_prompt());
    assert!(asks_now(&view, id, cx).contains(":least"), "nothing yet");
    cx.simulate_prompt_answer("Update");
    until(cx, "its new version", |cx| {
        asks_now(&view, id, cx) == "SELECT count(*) FROM sales.refunds"
    });
}

#[gpui::test]
fn an_answer_about_a_query_goes_back_into_it(cx: &mut TestAppContext) {
    cx.update(crate::editor::bind_keys);
    let (shell, _sent, cx) = shop_converse("sqz_window_move_answer", cx);
    key("cmd-t", cx);
    cx.simulate_input("SELECT count(*) FROM sales.refunds;");
    key("escape", cx);
    let (tabs, number) = shell.read_with(cx, |s, _| (s.tabs.len(), s.tabs[s.active].number));
    click("ask-about-query", cx);
    asks(&shell, "How much sales?", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the query", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its foot", |cx| cx.debug_bounds("ask-home-0").is_some());

    // The card over the question leads to the very tab.
    click("about-open-1", cx);
    assert_eq!(shell.read_with(cx, |s, _| s.tabs.len()), tabs);
    key("cmd-[", cx);
    assert_eq!(at(&shell, cx), Section::Converse);

    click("ask-home-0", cx);
    assert_eq!(at(&shell, cx), Section::Query);
    let now = shell.read_with(cx, |s, _| (s.tabs.len(), s.tabs[s.active].number));
    assert_eq!(now, (tabs, number));
    let sql = typed(&shell, cx);
    assert!(!sql.contains("count(*) FROM sales.refunds"), "{sql}");
    assert!(sql.ends_with(';'), "the rest is as it was: {sql}");
    // One press takes it back.
    key("cmd-z", cx);
    assert_eq!(typed(&shell, cx), "SELECT count(*) FROM sales.refunds;");
    click("came-back", cx);
    assert_eq!(at(&shell, cx), Section::Converse);
}
