//! A table's filters said in the person's own words, in a whole work
//! window: the model is told the columns and never a row, what comes back
//! is ordinary filters, and what they can't say is said.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::filter::Filter;
use sequelizer_engine::{AiAccess, ObjectKind};

use super::{click, open, shop_answered, until};
use crate::db::server_tests::wait;
use crate::io::Io;
use crate::shell::Shell;

fn reply(asked: &str) -> String {
    if !asked.contains("into filters on one table") {
        return super::describes_the_shop(asked);
    }
    let said = if asked.contains("state holds:") {
        // The rest isn't said again: it stands.
        "filter: state | is | open"
    } else if asked.contains("the unpaid ones") {
        "filter: state | is | unpaid\nfilter: total | over | 50"
    } else if asked.contains("big ones in Oslo") {
        "filter: total | at least | 90\nnot: in Oslo"
    } else if asked.contains("over ten and PAID") {
        "filter: total | over | 10\nfilter: state | is | PAID"
    } else {
        "I can't tell."
    };
    said.to_owned()
}

type Sent = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A window on a table of a hundred bills, its Data shown.
fn bills<'a>(
    name: &'static str,
    comment: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, Sent, &'a mut VisualTestContext) {
    cx.update(crate::field::bind_keys);
    cx.update(crate::shell::filters::bind_keys);
    let (shell, sent, cx) = shop_answered(name, AiAccess::Read, reply, cx);
    let io = Io::start().unwrap();
    let setup = open(&io, name);
    for sql in [
        "CREATE TABLE sales.bills (id int PRIMARY KEY, state text, total int)",
        "INSERT INTO sales.bills SELECT n, CASE WHEN n % 4 = 0 THEN 'open' ELSE 'paid' END, n \
         FROM generate_series(1, 100) n",
        &format!("COMMENT ON COLUMN sales.bills.state IS '{comment}'"),
        "ANALYZE sales.bills",
    ] {
        wait(setup.run(sql, 1)).unwrap();
    }
    shell.update(cx, |s, cx| {
        let connection = s.link.connection().unwrap().clone();
        Shell::load_catalog(&connection, name, cx);
    });
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        let bills = sequelizer_context::Name::new("sales", "bills");
        assistant.read_with(cx, |a, _| a.catalog().get(&bills).is_some())
    });
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_object("sales", "bills", ObjectKind::Table, true, false, window, cx);
        });
    });
    until(cx, "Data", |cx| cx.debug_bounds("sub-Data").is_some());
    click("sub-Data", cx);
    until(cx, "the rows", |cx| rows(&shell, cx) == Some(100));
    (shell, sent, cx)
}

fn rows(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<u64> {
    shell.read_with(cx, |s, cx| {
        let grid = s.active_tab().unwrap().shown().read(cx);
        (!grid.is_running()).then(|| grid.row_count()).flatten()
    })
}

fn filters(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, cx| {
        let tab = s.active_tab().unwrap();
        let view = tab.object.as_ref().unwrap().table().unwrap().read(cx);
        view.applied_filters(cx)
            .iter()
            .map(Filter::describe)
            .collect()
    })
}

fn say(words: &str, cx: &mut VisualTestContext) {
    click("filter-add", cx);
    cx.simulate_input(words);
    cx.simulate_keystrokes("enter");
}

#[gpui::test]
fn words_become_filters_with_a_way_back(cx: &mut TestAppContext) {
    let (shell, sent, cx) = bills("sqz_window_narrow", "", cx);
    say("over ten and PAID", cx);
    until(cx, "the filters", |cx| filters(&shell, cx).len() == 2);
    // Spelled as the column has it.
    assert_eq!(filters(&shell, cx), ["total > 10", "state = paid"]);
    until(cx, "their rows", |cx| rows(&shell, cx) == Some(67));
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "one question");
        assert!(sent[0].contains("sales.bills") && sent[0].contains("total"));
        assert!(!sent[0].contains("'open'") && !sent[0].contains("state holds"));
    }
    click("filter-undo", cx);
    assert_eq!(filters(&shell, cx).len(), 0);
    until(cx, "every row again", |cx| rows(&shell, cx) == Some(100));
    assert!(cx.debug_bounds("filter-undo").is_none());

    // What no filter can say is said before anything is applied.
    say("big ones in Oslo", cx);
    until(cx, "what is left out", |cx| {
        cx.debug_bounds("filter-left-out").is_some()
    });
    assert_eq!(filters(&shell, cx).len(), 0);
    click("filter-apply", cx);
    assert_eq!(filters(&shell, cx), ["total ≥ 90"]);
    until(cx, "the rest applied", |cx| rows(&shell, cx) == Some(11));

    // Or it is asked where more can be said, in the same words.
    say("big ones in Oslo", cx);
    until(cx, "what is left out", |cx| {
        cx.debug_bounds("filter-converse").is_some()
    });
    click("filter-converse", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
    assert_eq!(
        assistant.read_with(cx, crate::shell::assistant::Assistant::composed),
        "big ones in Oslo"
    );
}

/// Where data values may be sent, the model is told what the column holds
/// and picks; a column's name typed is still a column.
#[gpui::test]
fn a_word_the_column_lacks_is_looked_up(cx: &mut TestAppContext) {
    let (shell, sent, cx) = bills("sqz_window_narrow_values", "How far it is", cx);
    say("the unpaid ones", cx);
    until(cx, "the filter", |cx| !filters(&shell, cx).is_empty());
    assert_eq!(filters(&shell, cx), ["total > 50", "state = open"]);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].contains("state holds: paid | open"), "{}", sent[1]);
    }
    say("tot", cx);
    cx.run_until_parked();
    assert_eq!(sent.lock().unwrap().len(), 2, "a column: nothing is asked");
}

/// Marked personal, its values stay here: the person is shown them and
/// picks. With AI off there is nothing of it.
#[gpui::test]
fn a_personal_columns_values_are_never_told(cx: &mut TestAppContext) {
    let (shell, sent, cx) = bills("sqz_window_narrow_personal", "[pii]", cx);
    say("the unpaid ones", cx);
    until(cx, "the values to pick from", |cx| {
        cx.debug_bounds("filter-note").is_some() && cx.debug_bounds("filter-common-1").is_some()
    });
    let told = sent.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "never told: {told:?}");
    // The rest holds already.
    assert_eq!(filters(&shell, cx), ["total > 50"]);
    click("filter-common-1", cx);
    click("filter-apply", cx);
    assert_eq!(filters(&shell, cx), ["total > 50", "state = open"]);

    cx.update(|_, cx| crate::ai_switch::turn_app(false, cx));
    until(cx, "AI off", |cx| shell.read_with(cx, |s, cx| !s.ai_on(cx)));
    say("the unpaid ones", cx);
    assert!(cx.debug_bounds("filter-words").is_none());
    assert_eq!(sent.lock().unwrap().len(), 1);
}
