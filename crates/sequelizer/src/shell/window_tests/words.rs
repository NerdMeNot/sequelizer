//! Plain words in a query become SQL where they stand: in a whole work
//! window, with a model that answers from a script.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;

use super::{click, shop_answered, until};
use crate::shell::Shell;

fn reply(asked: &str) -> String {
    if !asked.contains("You edit SQL in Sequelizer") {
        return super::describes_the_shop(asked);
    }
    let sql = if asked.contains("can't plan the statement") {
        "SELECT status, count(*) FROM sales.refunds GROUP BY 1;"
    } else {
        "SELECT reason, count(*) FROM sales.refunds GROUP BY 1;"
    };
    format!("```sql\n{sql}\n```\nRefunds by status.")
}

fn typed(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| {
        let editor = &s.active_tab().unwrap().editor;
        editor.read(cx).text().to_owned()
    })
}

/// ⌘↵ on a sentence writes it as SQL there: tried on the planner and put
/// right before it is shown, never run, kept or put back.
#[gpui::test]
fn a_sentence_becomes_sql_where_it_stands(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_answered("sqz_window_words", AiAccess::SuggestOnly, reply, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.catalog().tables().is_empty())
    });
    sent.lock().unwrap().clear();
    let words = "refunds by status";
    let ask = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab(words, window, cx)));
        cx.run_until_parked();
        click("run", cx);
        until(cx, "the SQL", |cx| typed(&shell, cx).contains("GROUP BY"));
    };
    ask(cx);
    let written = typed(&shell, cx);
    assert!(written.contains("SELECT status"), "{written}");
    let asked = sent.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "put right once: {asked:?}");
    assert!(asked.iter().all(|asked| asked.contains(words)));
    // Its start is what is in view.
    let at = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            s.active_tab().unwrap().editor.read(cx).cursor_offset()
        })
    };
    assert_eq!(at(cx), 0);
    assert!(asked.iter().all(|asked| !asked.contains("marker-zq")));

    // Undone, the words stand again.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(typed(&shell, cx), words);

    // Kept, it is a statement like any other, not run by itself.
    ask(cx);
    cx.simulate_keystrokes("cmd-enter");
    cx.run_until_parked();
    let (sql, ran) = shell.read_with(cx, |s, cx| {
        let tab = s.active_tab().unwrap();
        assert_eq!(tab.editor.read(cx).cursor_offset(), typed_in(tab, cx).len());
        (typed_in(tab, cx), Shell::has_results(tab, cx))
    });
    assert!(sql.starts_with("SELECT status"), "{sql}");
    assert!(!sql.contains(words), "{sql}");
    assert!(!ran, "nothing runs until it is asked to");
    click("run", cx);
    until(cx, "its rows", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.results.read(cx).columns().is_some()
        })
    });
}

fn typed_in(tab: &crate::shell::QueryTab, cx: &gpui::App) -> String {
    tab.editor.read(cx).text().to_owned()
}

/// With AI off a sentence is only sent to the server, as ever.
#[gpui::test]
fn with_ai_off_words_are_run_as_typed(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_answered("sqz_window_words_off", AiAccess::Read, reply, cx);
    cx.update(|_, cx| crate::ai_switch::turn_app(false, cx));
    cx.run_until_parked();
    sent.lock().unwrap().clear();
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("refunds by status", window, cx)));
    cx.run_until_parked();
    click("run", cx);
    until(cx, "the server's answer", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.running.is_none() && Shell::has_results(tab, cx)
        })
    });
    assert_eq!(typed(&shell, cx), "refunds by status");
    assert!(sent.lock().unwrap().is_empty());
}

/// Asked before the tables are read, it waits for them.
#[gpui::test]
fn words_wait_for_the_tables(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_answered("sqz_window_words_wait", AiAccess::Read, reply, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.catalog().tables().is_empty())
    });
    sent.lock().unwrap().clear();
    let whole = assistant.update(cx, |a, _| a.unread_tables());
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_tab("refunds by status", window, cx)));
    cx.run_until_parked();
    click("run", cx);
    cx.run_until_parked();
    assert!(sent.lock().unwrap().is_empty(), "nothing goes without them");
    shell.update(cx, |s, cx| {
        s.assistant.update(cx, |a, cx| a.set_catalog(whole, cx));
        s.tables_read(cx);
    });
    until(cx, "the SQL", |cx| typed(&shell, cx).contains("GROUP BY"));
}
