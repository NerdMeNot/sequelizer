//! An answer changed in the person's words where it stands, in a whole
//! work window: for now, with a way back, and kept only once they say so.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;
use sequelizer_engine::chart::Chart;

use super::{click, shop_answered, until};
use crate::shell::Shell;
use crate::shell::questions::Questions;

const BY_STATUS: &str =
    "SELECT status, count(*) AS refunds FROM sales.refunds GROUP BY 1 ORDER BY 1";

fn reply(asked: &str) -> String {
    if !asked.contains("how one saved question is answered") {
        return super::describes_the_shop(asked);
    }
    let said = if asked.contains("which can't be used") {
        "said: Only the large ones\nsql:\nSELECT status, count(*) AS refunds \
         FROM sales.refunds WHERE amount > 0 GROUP BY 1 ORDER BY 1"
    } else if asked.contains("only the large ones") {
        "said: Only the large ones\nsql:\nSELECT status, count(*) AS refunds \
         FROM sales.refunds WHERE size > 0 GROUP BY 1 ORDER BY 1"
    } else if asked.contains("in one number") {
        "said: In one number\nchart: figure\nsql:\n```sql\n\
         SELECT count(*) AS refunds FROM sales.refunds;\n```"
    } else {
        "not: the weather"
    };
    said.to_owned()
}

type Sent = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A window on the kept question "By status", answered.
fn asked<'a>(
    name: &'static str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    Entity<Questions>,
    Sent,
    &'a mut VisualTestContext,
) {
    cx.update(crate::field::bind_keys);
    // The AI only suggests: what it writes is read as the person.
    let (shell, sent, cx): (Entity<Shell>, _, _) =
        shop_answered(name, AiAccess::SuggestOnly, reply, cx);
    click("rail-questions", cx);
    let view = shell.read_with(cx, |s, _| Entity::clone(&s.questions.view));
    super::dashboards::keep_drawn(&view, BY_STATUS, "By status", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the tables", |cx| {
        assistant.read_with(cx, |a, _| !a.catalog().tables().is_empty())
    });
    sent.lock().unwrap().clear();
    (shell, view, sent, cx)
}

fn say(words: &str, cx: &mut VisualTestContext) {
    click("question-change", cx);
    cx.simulate_input(words);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

fn reads(view: &Entity<Questions>, cx: &mut VisualTestContext) -> (Chart, usize) {
    until(cx, "the answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    view.read_with(cx, |view, _| {
        let (chart, rows) = view.reads().unwrap();
        (chart, rows.len())
    })
}

#[gpui::test]
fn an_answer_is_changed_in_words_and_kept_when_said(cx: &mut TestAppContext) {
    let (_, view, sent, cx) = asked("sqz_window_reshape", cx);
    let (chart, rows) = reads(&view, cx);
    assert!(rows > 1);

    say("in one number", cx);
    until(cx, "the change", |cx| {
        cx.debug_bounds("extras-keep").is_some()
    });
    assert!(cx.debug_bounds("reshape-box").is_none(), "the box closes");
    assert_eq!(reads(&view, cx), (Chart::Figure, 1));
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "one question");
        assert!(sent[0].contains("sales.refunds") && sent[0].contains("GROUP BY 1"));
        // What it can be told apart by is a table away.
        assert!(sent[0].contains("sales.orders"));
        assert!(!sent[0].contains("marker-zq"), "never a row");
    }

    // Nothing is kept by it, and Undo goes all the way back.
    let versions = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.versions_kept());
    assert_eq!(versions(cx), 1);
    click("extras-clear", cx);
    assert_eq!(reads(&view, cx), (chart, rows));
    assert!(cx.debug_bounds("extras-keep").is_none());

    say("in one number", cx);
    until(cx, "the change", |cx| {
        cx.debug_bounds("extras-keep").is_some()
    });
    reads(&view, cx);
    click("extras-keep", cx);
    until(cx, "it to be kept", |cx| versions(cx) == 2);
    assert!(cx.debug_bounds("extras-keep").is_none());
    until(cx, "its chart to be kept", |cx| {
        view.read_with(cx, |v, _| v.all()[0].look.chart == Chart::Figure)
    });
}

#[gpui::test]
fn a_query_the_server_refuses_is_put_right_once(cx: &mut TestAppContext) {
    let (shell, view, sent, cx) = asked("sqz_window_reshape_wrong", cx);
    let rows = reads(&view, cx).1;
    say("only the large ones", cx);
    until(cx, "the change", |cx| {
        cx.debug_bounds("extras-keep").is_some()
    });
    assert_eq!(reads(&view, cx).1, rows);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].contains("size"), "told what was wrong");
    }
    click("extras-clear", cx);
    reads(&view, cx);

    // What can't be done is said in the box, and changes nothing.
    say("the weather", cx);
    until(cx, "what is left out", |cx| {
        cx.debug_bounds("reshape-converse").is_some() && sent.lock().unwrap().len() == 3
    });
    assert!(cx.debug_bounds("extras-keep").is_none());
    click("reshape-converse", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
    assert_eq!(
        assistant.read_with(cx, crate::shell::assistant::Assistant::composed),
        "the weather"
    );
}

#[gpui::test]
fn a_chart_by_its_name_asks_nobody(cx: &mut TestAppContext) {
    let (_, view, sent, cx) = asked("sqz_window_reshape_plain", cx);
    let kept = view.read_with(cx, |v, _| v.all()[0].look.chart);
    say("as a pie", cx);
    assert_eq!(reads(&view, cx).0, Chart::Share);
    assert!(cx.debug_bounds("extras-keep").is_some());
    assert_eq!(sent.lock().unwrap().len(), 0, "nobody is asked");
    // Drawn so for now alone.
    assert_eq!(view.read_with(cx, |v, _| v.all()[0].look.chart), kept);
}

/// A tile changes where it stands. Its question changes with it once kept,
/// unless it is on another dashboard too: then the change is one of its own.
#[gpui::test]
fn a_tile_is_changed_in_place_and_no_other_with_it(cx: &mut TestAppContext) {
    let (shell, questions, _sent, cx) = asked("sqz_window_reshape_tile", cx);
    let (_, view) = super::dashboards::views(&shell, cx);
    click("rail-dashboards", cx);
    for (at, name) in ["Returns", "Weekly"].into_iter().enumerate() {
        super::dashboards::new_blank(cx);
        cx.simulate_input(name);
        click("put-1", cx);
        super::dashboards::read(&view, 1, cx);
        click("dashboard-done", cx);
        until(cx, "it to be kept", |cx| {
            view.read_with(cx, |v, _| v.all().len() == at + 1 && !v.editing())
        });
    }
    let as_it_was = super::dashboards::read(&view, 1, cx);
    let kept = |cx: &VisualTestContext| questions.read_with(cx, |v, _| v.all().len());
    let on = |name: &str, cx: &VisualTestContext| {
        view.read_with(cx, |v, _| {
            let board = v.all().iter().map(|one| &one.board);
            let mut named = board.filter(|board| *board.name == *name);
            named.next().unwrap().questions()
        })
    };
    let change = |words: &str, cx: &mut VisualTestContext| {
        click("tile-more-1", cx);
        click("tile-change", cx);
        cx.simulate_input(words);
        cx.simulate_keystrokes("enter");
        until(cx, "the change", |cx| {
            cx.debug_bounds("tile-keep-1").is_some()
        });
        super::dashboards::read(&view, 1, cx)
    };
    let keep = |cx: &mut VisualTestContext| {
        click("tile-keep-1", cx);
        until(cx, "it to be kept", |cx| {
            cx.debug_bounds("tile-keep-1").is_none()
        });
        super::dashboards::read(&view, 1, cx)
    };

    assert_eq!(change("in one number", cx), [(1, 1)]);
    click("tile-undo-1", cx);
    assert_eq!(super::dashboards::read(&view, 1, cx), as_it_was);
    assert_eq!(kept(cx), 1, "nothing was kept");

    // Returns asks the same question, which is left as it is.
    change("in one number", cx);
    assert_eq!(keep(cx), [(1, 1)]);
    assert_eq!(kept(cx), 2);
    assert_eq!(on("Returns", cx), [1]);
    assert_eq!(on("Weekly", cx), [2]);

    // This one is on no other: it is changed itself.
    change("only the large ones", cx);
    assert_eq!(keep(cx), as_it_was, "as many statuses");
    assert_eq!(kept(cx), 2, "no question more");
    assert_eq!(on("Weekly", cx), [2]);
}

/// With AI turned off the box closes, and nothing offers it any more.
#[gpui::test]
fn turned_off_the_box_goes(cx: &mut TestAppContext) {
    let (_, _, _, cx) = asked("sqz_window_reshape_off", cx);
    click("question-change", cx);
    until(cx, "the box", |cx| cx.debug_bounds("reshape-box").is_some());
    cx.update(|_, cx| crate::ai_switch::turn_app(false, cx));
    until(cx, "it to be gone", |cx| {
        cx.debug_bounds("reshape-box").is_none() && cx.debug_bounds("question-change").is_none()
    });
}
