//! Dashboards in a whole work window: made from questions, arranged by
//! hand, filtered together, and reached from a question and an answer.

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

use super::{asks, click, open, shop_converse, until, wait};
use crate::io::Io;
use crate::shell::Shell;
use crate::shell::dashboards::Dashboards;
use crate::shell::questions::Questions;

pub(super) fn views(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
) -> (Entity<Questions>, Entity<Dashboards>) {
    shell.read_with(cx, |s, _| {
        let questions = Entity::clone(&s.questions.view);
        (questions, Entity::clone(&s.dashboards.view))
    })
}

/// Keeps a question by what it asks.
pub(super) fn keep(view: &Entity<Questions>, sql: &str, name: &str, cx: &mut VisualTestContext) {
    let had = view.read_with(cx, |view, _| view.all().len());
    for (what, of) in [("write", sql), ("keep", name)] {
        view.update_in(cx, |view, window, cx| view.dev_take(what, of, window, cx));
        cx.run_until_parked();
    }
    until(cx, "the question", |cx| {
        view.read_with(cx, |view, _| view.all().len() > had)
    });
    cx.run_until_parked();
}

/// Adds the filter a question on the page has as `name`, once what its
/// questions ask is known: before, it would be one of nobody's.
fn filter_by(view: &Entity<Dashboards>, name: &str, cx: &mut VisualTestContext) {
    until(cx, "what the questions ask", |cx| {
        view.read_with(cx, |view, _| view.knows_its_questions())
    });
    view.update_in(cx, |view, window, cx| {
        view.dev_take("filter", name, window, cx);
    });
}

/// The same, once its answer has said how it is drawn.
pub(super) fn keep_drawn(
    view: &Entity<Questions>,
    sql: &str,
    name: &str,
    cx: &mut VisualTestContext,
) {
    view.update_in(cx, |view, window, cx| {
        view.dev_take("write", sql, window, cx);
    });
    until(cx, "its answer", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    let had = view.read_with(cx, |view, _| view.all().len());
    view.update_in(cx, |view, window, cx| {
        view.dev_take("keep", name, window, cx);
    });
    until(cx, "the question", |cx| {
        view.read_with(cx, |view, _| view.all().len() > had)
    });
    // Its own page reads it again.
    until(cx, "its answer, kept", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    cx.run_until_parked();
}

pub(super) fn read(
    view: &Entity<Dashboards>,
    tiles: usize,
    cx: &mut VisualTestContext,
) -> Vec<(u32, usize)> {
    until(cx, "the tiles", |cx| {
        view.read_with(cx, |view, _| {
            view.reads().is_some_and(|(_, rows)| rows.len() == tiles)
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.reads().unwrap().1)
}

/// Where tile `id` is, in columns and rows: x, y, w, h.
fn spot(view: &Entity<Dashboards>, id: u32, cx: &VisualTestContext) -> (u16, u16, u16, u16) {
    view.read_with(cx, |view, _| {
        let spot = view.reads().unwrap().0.tile(id).unwrap().spot;
        (spot.x, spot.y, spot.w, spot.h)
    })
}

/// Takes hold of `selector` and lets go `by` further.
fn drag(selector: &'static str, by: (f32, f32), cx: &mut VisualTestContext) {
    let from = cx.debug_bounds(selector).unwrap().center();
    let to = from + point(px(by.0), px(by.1));
    let held = MouseButton::Left;
    cx.simulate_mouse_down(from, held, Modifiers::none());
    // The first move takes hold, the next carries.
    cx.simulate_mouse_move(from + point(px(6.), px(6.)), held, Modifiers::none());
    cx.simulate_mouse_move(to, held, Modifiers::none());
    cx.simulate_mouse_move(to, held, Modifiers::none());
    cx.simulate_mouse_up(to, held, Modifiers::none());
    cx.run_until_parked();
}

/// "New dashboard", from nothing.
pub(super) fn new_blank(cx: &mut VisualTestContext) {
    click("dashboard-new", cx);
    click("new-blank", cx);
}

const BIG: &str = "SELECT status, count(*) FROM sales.refunds \
                   WHERE amount >= :at_least GROUP BY 1 ORDER BY 1";
const ALL: &str = "SELECT id, amount FROM sales.refunds ORDER BY id";

/// One is made by pressing questions, arranged by dragging, kept with
/// Done; a filter over it is heard by the tile that has it.
#[gpui::test]
fn a_dashboard_is_made_arranged_and_filtered(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, BIG, "Big ones", cx);
    keep(&questions, ALL, "All of them", cx);
    let ids = questions.read_with(cx, |view, _| {
        let id = |name: &str| view.all().iter().find(|q| &*q.name == name).unwrap().id;
        (id("Big ones"), id("All of them"))
    });
    assert_eq!(ids, (1, 2), "the rows pressed below");

    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("put-2", cx);
    let before = read(&view, 2, cx);
    assert_eq!(spot(&view, 1, cx), (0, 0, 6, 5));
    assert_eq!(spot(&view, 2, cx), (6, 0, 6, 5));

    // Dragged below the other, then made lower by its corner.
    let left = |selector, cx: &mut VisualTestContext| {
        f32::from(cx.debug_bounds(selector).unwrap().origin.x)
    };
    let over = left("tile-1", cx) - left("tile-2", cx);
    drag("tile-2", (over, 330.), cx);
    assert_eq!(spot(&view, 2, cx), (0, 5, 6, 5));
    drag("tile-corner-1", (0., -62.), cx);
    assert_eq!(spot(&view, 1, cx), (0, 0, 6, 4));
    assert_eq!(spot(&view, 2, cx), (0, 4, 6, 5), "it closes up");
    click("dashboard-undo", cx);
    assert_eq!(spot(&view, 1, cx), (0, 0, 6, 5));

    click("dashboard-filters", cx);
    filter_by(&view, "at_least", cx);
    cx.run_until_parked();
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    assert_eq!(
        read(&view, 2, cx),
        before,
        "an empty filter changes nothing"
    );
    view.read_with(cx, |view, _| {
        let board = &view.all()[0].board;
        assert_eq!(&*board.name, "Returns");
        assert_eq!(board.filters.len(), 1);
    });

    // Said over the page, only the tile that has it reads other rows.
    click("over-at_least", cx);
    cx.simulate_input("20");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let after = read(&view, 2, cx);
    let rows = |of: &[(u32, usize)], id| of.iter().find(|(tile, _)| *tile == id).unwrap().1;
    assert!(rows(&after, 1) < rows(&before, 1), "{before:?} {after:?}");
    assert_eq!(rows(&after, 2), rows(&before, 2));

    // Off from its menu: the question stays.
    click("tile-more-2", cx);
    click("tile-off", cx);
    until(cx, "it to be off", |cx| {
        view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == 1)
    });
    assert_eq!(questions.read_with(cx, |view, _| view.all().len()), 2);
}

/// A question goes on the dashboard being looked at from the panel beside
/// it: at once, one after another, with no editing, and is taken back where
/// it was pressed. The list at the left goes on showing the dashboards.
#[gpui::test]
fn questions_are_put_on_without_editing(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_add", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    for (sql, name) in [(ALL, "One"), (BIG, "Two"), ("SELECT 3 AS three", "Three")] {
        keep(&questions, sql, name, cx);
    }
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    read(&view, 1, cx);
    assert!(cx.debug_bounds("adding").is_none(), "Done closes the panel");

    click("dashboard-add", cx);
    assert!(cx.debug_bounds("dashboard-1").is_some());
    assert!(cx.debug_bounds("tile-1").is_some(), "it stays in view");
    // Pressed before the first is kept: neither is lost.
    view.update_in(cx, |view, window, cx| {
        view.dev_take("put", "Two", window, cx);
        view.dev_take("put", "Three", window, cx);
        assert!(!view.editing());
    });
    let kept = |cx: &mut VisualTestContext, tiles| {
        until(cx, "it to be kept", |cx| {
            view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == tiles)
        });
    };
    kept(cx, 3);
    assert_eq!(read(&view, 3, cx).len(), 3, "each new one is read");
    // One on it already is shown, never put on twice.
    click("put-1", cx);
    assert!(cx.debug_bounds("unput-1").is_none(), "not put on here");
    click("unput-3", cx);
    kept(cx, 2);
    assert!(cx.debug_bounds("tile-3").is_none());
    assert!(cx.debug_bounds("unput-3").is_none());

    // Typed, the first found that isn't on it goes on; esc closes.
    cx.simulate_input("three");
    cx.simulate_keystrokes("enter");
    kept(cx, 3);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("adding").is_none());

    // Another like it, from the list.
    click("dashboard-new", cx);
    click("new-copy", cx);
    until(cx, "the copy", |cx| {
        view.read_with(cx, |view, _| view.shown() == Some(2))
    });
}

/// Puts a query in the tab in front and runs it.
pub(super) fn run_query(shell: &Entity<Shell>, sql: &str, cx: &mut VisualTestContext) {
    shell.update(cx, |s, cx| {
        let editor = Entity::clone(&s.active_tab().unwrap().editor);
        editor.update(cx, |editor, cx| editor.replace_all(sql, cx));
    });
    cx.run_until_parked();
    click("run", cx);
    until(cx, "its rows", |cx| {
        shell.read_with(cx, |s, cx| {
            let tab = s.active_tab().unwrap();
            tab.running.is_none() && tab.shown().read(cx).columns().is_some()
        })
    });
    cx.run_until_parked();
}

/// A query written for a dashboard goes on it in one press, which leads
/// back there: for one kept, and for one still being made.
#[gpui::test]
fn a_query_written_for_a_dashboard_goes_back_on_it(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_write", cx);
    let (questions, view) = views(&shell, cx);
    let shows = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.dashboards_shown());
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-query", cx);
    assert!(!shows(cx));
    // Nothing to put on it yet.
    click("made-for-put", cx);
    assert!(!shows(cx));
    run_query(&shell, "SELECT status FROM sales.refunds", cx);
    click("made-for-put", cx);
    until(cx, "the way back", |cx| shows(cx));
    assert_eq!(read(&view, 1, cx).len(), 1);
    assert!(view.read_with(cx, |view, _| view.editing()));

    // Started before Done, it goes on the one that was kept.
    click("put-query", cx);
    click("rail-dashboards", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    click("rail-query", cx);
    run_query(&shell, "SELECT amount FROM sales.refunds", cx);
    click("made-for-put", cx);
    until(cx, "it on the kept one", |cx| {
        view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == 2)
    });
    assert!(shows(cx));
    assert!(!view.read_with(cx, |view, _| view.editing()));
    read(&view, 2, cx);
    assert_eq!(questions.read_with(cx, |view, _| view.all().len()), 2);
    click("rail-query", cx);
    assert!(cx.debug_bounds("made-for-put").is_none(), "done with");

    // One left behind takes what was started for it along.
    click("rail-dashboards", cx);
    new_blank(cx);
    click("put-query", cx);
    assert!(cx.debug_bounds("made-for-put").is_some());
    click("rail-dashboards", cx);
    click("dashboard-discard", cx);
    click("rail-query", cx);
    assert!(cx.debug_bounds("made-for-put").is_none());
}

/// Asked for from a dashboard, an answer goes on that one in one press; so
/// does a question gone to from there.
#[gpui::test]
fn what_is_asked_for_a_dashboard_goes_back_on_it(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_askfor", cx);
    let (questions, view) = views(&shell, cx);
    let shows = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.dashboards_shown());
    click("rail-questions", cx);
    keep(&questions, ALL, "First", cx);
    keep(&questions, BIG, "Second", cx);
    assert!(cx.debug_bounds("question-there").is_none(), "from nowhere");
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });

    // The second is the question left open.
    click("rail-questions", cx);
    click("question-there", cx);
    assert!(shows(cx));
    read(&view, 2, cx);
    click("rail-questions", cx);
    assert!(cx.debug_bounds("question-there").is_none(), "on it already");

    click("rail-dashboards", cx);
    click("dashboard-add", cx);
    click("put-ask", cx);
    assert!(cx.debug_bounds("detach-For Returns").is_some());
    asks(&shell, "How much sales?", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the query", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its card", |cx| cx.debug_bounds("ask-put-0").is_some());
    until(cx, "the end", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    click("ask-put-0", cx);
    until(cx, "the way back", |cx| shows(cx));
    until(cx, "it on the dashboard", |cx| {
        view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == 3)
    });
    read(&view, 3, cx);

    // Another conversation isn't for it.
    click("rail-converse", cx);
    assistant.update(cx, crate::shell::assistant::Assistant::forget);
    cx.run_until_parked();
    assert!(cx.debug_bounds("detach-For Returns").is_none());
}

/// Discard leaves a dashboard as it was, and another one waits for the
/// one being changed.
#[gpui::test]
fn discard_brings_back_what_was_kept(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_discard", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, ALL, "All of them", cx);

    // From the question's own page, onto a new one.
    click("question-put", cx);
    click("put-on-new", cx);
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown()));
    cx.simulate_input("First");
    read(&view, 1, cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });

    click("dashboard-edit", cx);
    click("tile-close-1", cx);
    assert!(view.read_with(cx, |view, _| view.reads().unwrap().0.tiles.is_empty()));
    view.update_in(cx, |view, window, cx| view.start_new(None, window, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.shown()), Some(1));
    click("dashboard-discard", cx);
    assert_eq!(read(&view, 1, cx).len(), 1);

    // It says where it is on both sides.
    click("rail-questions", cx);
    click("question-put", cx);
    assert!(cx.debug_bounds("put-on-1").is_some());
    click("put-on-1", cx);
    let tiles = view.read_with(cx, |view, _| view.all()[0].board.tiles.len());
    assert_eq!(tiles, 1, "on it already: pressing it does nothing");
}

/// An answer goes on a dashboard from its card, kept as a question on the
/// way, and the dashboard leads back to the conversation.
#[gpui::test]
fn an_answer_goes_on_a_dashboard_and_leads_back(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_answer", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, ALL, "All of them", cx);
    click("question-put", cx);
    click("put-on-new", cx);
    cx.simulate_input("Returns");
    read(&view, 1, cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });

    click("rail-converse", cx);
    asks(&shell, "How much sales?", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "the query", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its card", |cx| cx.debug_bounds("ask-put-0").is_some());
    until(cx, "the end", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    click("ask-put-0", cx);
    click("put-add", cx);
    until(cx, "it to be on", |cx| {
        view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == 2)
    });
    cx.run_until_parked();
    assert_eq!(questions.read_with(cx, |view, _| view.all().len()), 2);
    assert!(
        shell.read_with(cx, |s, _| s.converse_shown()),
        "still there"
    );

    // The card leads to it now, and it leads back.
    click("ask-put-0", cx);
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown()));
    read(&view, 2, cx);
    click("came-back", cx);
    assert!(shell.read_with(cx, |s, _| s.converse_shown()));
}

/// A tile found by name over the question box is what the next question is
/// about: its SQL goes to the model, a card over the question leads to it,
/// and the answer takes its place, or goes beside it.
#[gpui::test]
fn an_answer_about_a_tile_takes_its_place(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_dash_tile", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, ALL, "Every refund", cx);
    click("question-put", cx);
    click("put-on-new", cx);
    cx.simulate_input("Returns");
    read(&view, 1, cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });

    click("rail-converse", cx);
    click("converse-add", cx);
    cx.simulate_input("on returns");
    click("converse-found-0", cx);
    assert!(cx.debug_bounds("detach-Every refund, on Returns").is_some());
    asks(&shell, "How much sales?", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let settled = |cx: &mut VisualTestContext| {
        until(cx, "the query", |cx| {
            assistant.read_with(cx, |a, _| !a.busy())
        });
    };
    settled(cx);
    assert!(
        sent.lock().unwrap().iter().any(|text| {
            text.contains("the dashboard tile \u{201c}Every refund\u{201d}") && text.contains(ALL)
        }),
        "the model is told what the question is about"
    );
    assert!(
        assistant.read_with(cx, |a, _| a.about_next().is_none()),
        "it went with that question"
    );
    let first = assistant.read_with(cx, |a, _| a.asked_count());
    assert_eq!(first, 1);
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its foot", |cx| {
        cx.debug_bounds("ask-instead-0").is_some()
    });
    settled(cx);
    assert!(cx.debug_bounds("ask-put-0").is_none());

    click("ask-instead-0", cx);
    until(cx, "it to stand there", |cx| {
        view.read_with(cx, |view, _| {
            let board = &view.all()[0].board;
            board.tiles.len() == 1 && board.questions() != [1]
        })
    });
    cx.run_until_parked();
    assert!(
        shell.read_with(cx, |s, _| s.converse_shown()),
        "still there"
    );
    assert!(cx.debug_bounds("ask-instead-0").is_none(), "it is on now");
    assert_eq!(questions.read_with(cx, |view, _| view.all().len()), 2);

    // The card over the question leads to the dashboard, which leads back.
    click("about-open-1", cx);
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown()));
    click("came-back", cx);

    // A follow-up is about the same tile.
    asks(&shell, "How much sales is that?", cx);
    settled(cx);
    assistant.update(cx, crate::shell::assistant::Assistant::run_asked);
    until(cx, "its foot", |cx| {
        cx.debug_bounds("ask-beside-1").is_some()
    });
    settled(cx);
    click("ask-beside-1", cx);
    until(cx, "it to be beside", |cx| {
        view.read_with(cx, |view, _| view.all()[0].board.tiles.len() == 2)
    });
    let spots = view.read_with(cx, |view, _| view.all()[0].board.placed(0));
    assert_eq!(spots[0].1.y, spots[1].1.y);
}

/// A mark pressed on a tile filters them all by it, and is looked into in
/// Questions, with the way back.
#[gpui::test]
fn a_tile_filters_the_others_and_is_looked_into(cx: &mut TestAppContext) {
    const ONE: &str = "SELECT id, amount FROM sales.refunds WHERE status = :status ORDER BY id";
    const EACH: &str = "SELECT status, count(*) AS refunds FROM sales.refunds \
                        GROUP BY 1 ORDER BY 1";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_press", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep_drawn(&questions, EACH, "By status", cx);
    keep(&questions, ONE, "One status", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("put-2", cx);
    click("dashboard-filters", cx);
    filter_by(&view, "status", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    let rows = |of: &[(u32, usize)], id| of.iter().find(|(tile, _)| *tile == id).unwrap().1;
    let before = read(&view, 2, cx);

    click("mark-0-0", cx);
    click("offer-0-0", cx);
    // The rows it had stay until the filtered ones are in.
    let started = std::time::Instant::now();
    let after = loop {
        let after = read(&view, 2, cx);
        let is_filtered = rows(&after, 2) != rows(&before, 2);
        if is_filtered || started.elapsed() > std::time::Duration::from_secs(20) {
            break after;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    };
    assert!(
        rows(&after, 2) > 0 && rows(&after, 2) < rows(&before, 2),
        "{before:?} {after:?}, {}",
        view.read_with(cx, |view, _| view.told())
    );
    assert_eq!(rows(&after, 1), rows(&before, 1));

    // Pressed again it lets go; its rows are a page of their own.
    click("mark-0-0", cx);
    click("offer-0-0", cx);
    assert_eq!(read(&view, 2, cx), before);
    click("mark-0-0", cx);
    click("offer-1-0", cx);
    assert!(shell.read_with(cx, |s, _| s.questions_shown()));
    until(cx, "its rows", |cx| {
        questions.read_with(cx, |view, _| view.reads().is_some())
    });
    cx.run_until_parked();
    click("closer-back", cx);
    assert!(shell.read_with(cx, |s, _| s.dashboards_shown()));
    assert_eq!(read(&view, 2, cx), before, "nothing read again");
}

/// A filter changed and put back while its answer was still being read: the
/// late answer is another value's, and never shows under this one's name.
#[gpui::test]
fn a_late_answer_is_never_shown_under_another_filter(cx: &mut TestAppContext) {
    const SLOW: &str = "SELECT id, note FROM sales.orders \
                        CROSS JOIN (SELECT pg_sleep(0.4)) s WHERE id <= :most ORDER BY id";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_late", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, SLOW, "The first few", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Late");
    click("put-1", cx);
    filter_by(&view, "most", cx);
    let set = |value: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            view.dev_take("set", value, window, cx);
        });
    };
    set("most=2", cx);
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| {
        view.reads().is_none_or(|(_, rows)| rows != [(1, 2)])
    }) {
        let told = view.read_with(cx, |view, _| view.told());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "{told}"
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    set("most=1", cx);
    cx.run_until_parked();
    set("most=2", cx);
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(1500) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        let rows = view.read_with(cx, |view, _| view.reads().unwrap().1);
        assert_eq!(rows, [(1, 2)], "it says 2");
    }
}

/// Changed in another window while it is being edited here: Done says so
/// before it writes over it, and Discard shows the other one's.
#[gpui::test]
fn done_never_writes_over_another_windows_dashboard_unsaid(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_two", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, ALL, "All of them", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Mine");
    click("put-1", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    view.update_in(cx, |view, window, cx| view.dev_take("edit", "", window, cx));
    cx.run_until_parked();
    let (id, mut theirs) = view.read_with(cx, |view, _| {
        let kept = &view.all()[0];
        (kept.id, kept.board.clone())
    });
    theirs.name = "Theirs".into();
    let saving = cx.update(|_, cx| {
        cx.global::<crate::local::Local>()
            .ask(move |store| store.save_dashboard(id, &theirs).unwrap())
    });
    assert_eq!(wait(saving), Some(true));
    click("dashboard-done", cx);
    let name =
        |cx: &VisualTestContext| view.read_with(cx, |view, _| view.all()[0].board.name.to_string());
    until(cx, "theirs to be read", |cx| name(cx) == "Theirs");
    assert!(view.read_with(cx, |view, _| view.editing()), "still here");
    click("dashboard-done", cx);
    until(cx, "mine to be kept, now it is asked for", |cx| {
        name(cx) == "Mine" && view.read_with(cx, |view, _| !view.editing())
    });
}

/// A filter on a column reaches the questions whose rows have it, though
/// none has a filter of its own, and the picked tile can be left out.
#[gpui::test]
fn a_filter_on_a_column_reaches_every_tile_that_has_it(cx: &mut TestAppContext) {
    const EACH: &str = "SELECT status, count(*) AS refunds FROM sales.refunds \
                        GROUP BY 1 ORDER BY 1";
    const NOTES: &str = "SELECT id, note FROM sales.orders ORDER BY id";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_column", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    for (sql, name) in [(EACH, "By status"), (ALL, "All of them"), (NOTES, "Notes")] {
        keep(&questions, sql, name, cx);
    }
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    for put in ["put-1", "put-2", "put-3"] {
        click(put, cx);
    }
    let rows = |of: &[(u32, usize)], id| of.iter().find(|(tile, _)| *tile == id).unwrap().1;
    let before = read(&view, 3, cx);

    // The order's key is what a refund's points at: all three hear it.
    click("dashboard-filters", cx);
    click("filter-add", cx);
    cx.simulate_input("order_id");
    click("add-on-sales.refunds.order_id", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    click("over-order_id", cx);
    // One of a list is ticked, then what is ticked is applied.
    cx.simulate_input("7");
    cx.simulate_keystrokes("enter enter");
    cx.run_until_parked();
    let after = read(&view, 3, cx);
    assert_eq!(
        [1, 2, 3].map(|id| rows(&after, id)),
        [1, 1, 1],
        "{before:?}"
    );
    // A range typed where a value goes is one, and the pill says so.
    click("over-order_id", cx);
    cx.simulate_input("5 to 3");
    until(cx, "the range to pick", |cx| {
        cx.debug_bounds("value-way").is_some()
    });
    cx.simulate_keystrokes("enter");
    let ranged = read(&view, 3, cx);
    // Three refunds, of two statuses.
    assert_eq!([1, 2, 3].map(|id| rows(&ranged, id)), [2, 3, 3]);

    // Kept under a name, it is one press away from how it starts.
    click("dashboard-views", cx);
    cx.simulate_input("Three to five");
    click("view-save", cx);
    until(cx, "the view to be kept", |cx| {
        view.read_with(cx, |view, _| view.all()[0].views.len() == 1)
    });
    click("dashboard-views", cx);
    click("view-start", cx);
    assert_eq!(read(&view, 3, cx), before);
    click("dashboard-views", cx);
    assert!(
        cx.debug_bounds("view-save").is_none(),
        "there is nothing to save"
    );
    click("view-0", cx);
    assert_eq!(read(&view, 3, cx), ranged);
    click("dashboard-views", cx);
    click("view-gone-0", cx);
    until(cx, "the view to be gone", |cx| {
        view.read_with(cx, |view, _| view.all()[0].views.is_empty())
    });
    cx.simulate_keystrokes("escape");

    // Told to leave one alone, it shows everything again.
    click("dashboard-edit", cx);
    click("dashboard-filters", cx);
    click("listens-2", cx);
    click("fills-none", cx);
    let left = read(&view, 3, cx);
    assert_eq!(rows(&left, 2), rows(&before, 2));
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| !view.editing())
    });
    assert_eq!(rows(&read(&view, 3, cx), 2), rows(&before, 2));
}

/// Part of a text typed where a value goes holds every row with it in.
#[gpui::test]
fn a_filter_takes_part_of_a_text(cx: &mut TestAppContext) {
    const NOTES: &str = "SELECT id, note FROM sales.orders ORDER BY id";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_holds", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, NOTES, "Notes", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Orders");
    click("put-1", cx);
    let all = read(&view, 1, cx);
    click("dashboard-filters", cx);
    click("filter-add", cx);
    cx.simulate_input("note");
    click("add-on-sales.orders.note", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    let mut hold = |part: &str| {
        click("over-note", cx);
        // What it holds already is in the box, to be typed over.
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input(part);
        until(cx, "the way to pick", |cx| {
            cx.debug_bounds("value-way").is_some()
        });
        click("value-way", cx);
        read(&view, 1, cx)
    };
    assert_eq!(hold("KER-z"), all, "in any case");
    assert_eq!(hold("nowhere")[0].1, 0);
    assert_eq!(hold("%")[0].1, 0, "a sign is itself");
}

/// Every answer over time by one stretch, for now; the page alone; and
/// another like it, on the same questions.
#[gpui::test]
fn a_dashboard_is_gathered_shown_whole_and_duplicated(cx: &mut TestAppContext) {
    const DAILY: &str = "SELECT date_trunc('day', now() - id * interval '1 day') AS day, \
                         count(*) AS refunds FROM sales.refunds GROUP BY 1 ORDER BY 1";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_by", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, DAILY, "Daily", cx);
    keep(&questions, ALL, "All of them", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("put-2", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| !view.editing())
    });
    let rows = |of: &[(u32, usize)], id| of.iter().find(|(tile, _)| *tile == id).unwrap().1;
    assert_eq!(rows(&read(&view, 2, cx), 1), 20);
    click("dashboard-by", cx);
    click("by-year", cx);
    let by_year = read(&view, 2, cx);
    assert!(rows(&by_year, 1) <= 2, "{by_year:?}");
    assert_eq!(rows(&by_year, 2), 20, "not over time: as it is");

    click("dashboard-more", cx);
    click("dashboard-full", cx);
    assert!(cx.debug_bounds("rail-questions").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-questions").is_some());

    click("dashboard-more", cx);
    click("dashboard-twin", cx);
    until(cx, "the other", |cx| {
        view.read_with(cx, |view, _| {
            view.all().len() == 2 && view.shown() == Some(2)
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(&*view.all()[1].board.name, "Returns 2");
        assert_eq!(view.all()[0].board.tiles, view.all()[1].board.tiles);
    });
}

/// Pages: made, named, a tile sent to one, only the one shown read, and
/// undone; ⌃⇥ goes along them.
#[gpui::test]
fn a_dashboard_has_pages_and_reads_only_the_one_shown(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_tabs", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep(&questions, "SELECT 1 AS one", "One", cx);
    keep(&questions, ALL, "All of them", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    cx.simulate_input("Returns");
    click("put-1", cx);
    click("put-2", cx);
    read(&view, 2, cx);
    assert!(cx.debug_bounds("tab-add").is_none(), "no pages, no strip");
    click("put-tab", cx);
    cx.simulate_input("Details");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let names = |view: &Dashboards| -> Vec<String> {
        let (board, _) = view.reads().unwrap();
        board.tabs.iter().map(|tab| tab.name.to_string()).collect()
    };
    view.read_with(cx, |view, _| assert_eq!(names(view), ["Tab 1", "Details"]));
    assert!(
        cx.debug_bounds("tile-1").is_none(),
        "an empty page is shown"
    );

    // Dropped on a tab, a tile goes to that page.
    click("tab-1", cx);
    let to = cx.debug_bounds("tab-2").unwrap().center();
    let from = cx.debug_bounds("tile-2").unwrap().center();
    drag(
        "tile-2",
        (f32::from(to.x - from.x), f32::from(to.y - from.y)),
        cx,
    );
    assert!(cx.debug_bounds("tile-2").is_some(), "its page is shown");
    assert!(cx.debug_bounds("tile-1").is_none());
    click("dashboard-undo", cx);
    let on = |view: &Dashboards, tab| view.reads().unwrap().0.on(tab).count();
    view.read_with(cx, |view, _| assert_eq!((on(view, 1), on(view, 2)), (2, 0)));
    click("tab-1", cx);
    drag(
        "tile-2",
        (f32::from(to.x - from.x), f32::from(to.y - from.y)),
        cx,
    );
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| !view.editing())
    });

    // Read again: the page shown, and the other once it is gone to.
    let before = view.read_with(cx, |view, _| view.when_read(1));
    click("dashboard-refresh", cx);
    read(&view, 2, cx);
    let first = |view: &Dashboards| view.when_read(1);
    assert_eq!(view.read_with(cx, |view, _| first(view)), before);
    cx.simulate_keystrokes("ctrl-tab");
    read(&view, 2, cx);
    assert!(cx.debug_bounds("tile-1").is_some());
    assert_ne!(view.read_with(cx, |view, _| first(view)), before);

    // Taken off with what is on it, the page left is the dashboard.
    click("dashboard-edit", cx);
    click("tab-1", cx);
    click("tab-off", cx);
    view.read_with(cx, |view, _| {
        assert_eq!(names(view), [] as [&str; 0]);
        assert_eq!(on(view, 0), 1);
    });
}

/// One made from a table opens being changed, its questions kept with it:
/// what is taken off goes, and all of it does on Discard.
#[gpui::test]
fn a_first_dashboard_is_made_from_a_table(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_made", cx);
    let (questions, view) = views(&shell, cx);
    let io = cx.read(|cx| open(cx.global::<Io>(), "sqz_window_dash_made"));
    for sql in [
        "CREATE TABLE sales.visits (id int PRIMARY KEY, channel text, seen_at timestamptz)",
        "INSERT INTO sales.visits SELECT g, CASE g % 3 WHEN 0 THEN 'web' ELSE 'shop' END, \
         timestamptz '2025-01-01' + g * interval '1 day' FROM generate_series(1, 300) g",
        "ANALYZE sales.visits",
    ] {
        wait(io.run(sql, 1)).unwrap();
    }
    click("rail-explorer", cx);
    click("refresh-explorer", cx);
    click("rail-dashboards", cx);
    until(cx, "a table to start from", |cx| {
        cx.debug_bounds("make-from-0").is_some()
    });
    let made = |cx: &mut VisualTestContext| {
        click("make-from-0", cx);
        until(cx, "it to be made", |cx| {
            view.read_with(cx, |view, _| view.editing() && view.reads().is_some())
        });
        let tiles = view.read_with(cx, |view, _| view.reads().unwrap().0.tiles.len());
        assert!(tiles >= 2, "{tiles} tiles");
        read(&view, tiles, cx);
        until(cx, "its questions", |cx| {
            questions.read_with(cx, |view, _| view.all().len() == tiles)
        });
        tiles
    };
    made(cx);
    click("dashboard-discard", cx);
    until(cx, "nothing left of it", |cx| {
        questions.read_with(cx, |view, _| view.all().is_empty())
    });
    assert_eq!(view.read_with(cx, |view, _| view.all().len()), 0);

    // One begun while another is being made stays, with nothing of the
    // other's left.
    view.update_in(cx, |view, window, cx| {
        let begin = questions.read(cx).begins(1, cx).remove(0);
        view.make(&begin, window, cx);
        view.start_new(None, window, cx);
    });
    cx.simulate_input("Mine");
    until(cx, "the other to be let go", |cx| {
        view.read_with(cx, |view, _| !view.is_making())
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.unfinished().unwrap().contains("Mine"));
    });
    questions.read_with(cx, |view, _| assert_eq!(view.all(), []));
    click("dashboard-discard", cx);

    let tiles = made(cx);
    click("tile-close-1", cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept without the one taken off", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
            && questions.read_with(cx, |view, _| view.all().len() == tiles - 1)
    });
    // With none open, the ones there are come before what could be made.
    view.update_in(cx, |view, window, cx| {
        view.dev_take("close", "", window, cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("make-from-0").is_some());
    click("dashboard-card-0", cx);

    // It comes with its filters: when, and what tells its rows apart. Each
    // list is counted as the others are, and values can be left out.
    let before = read(&view, tiles - 1, cx);
    click("over-when", cx);
    cx.simulate_input("jan 2025");
    cx.simulate_keystrokes("enter");
    let january = read(&view, tiles - 1, cx);
    assert_ne!(january, before);
    click("over-channel", cx);
    until(cx, "the list, counted in that month", |cx| {
        cx.debug_bounds("values-counted-with").is_some() && cx.debug_bounds("value-1").is_some()
    });
    click("value-kept-1", cx);
    click("value-0", cx);
    cx.simulate_keystrokes("enter");
    let without = read(&view, tiles - 1, cx);
    assert_ne!(without, january, "the shop is left out");
    // One press, and every filter is as the dashboard starts.
    click("filters-reset", cx);
    assert_eq!(read(&view, tiles - 1, cx), before);
    assert!(cx.debug_bounds("filters-reset").is_none());
}

/// Resting on a month in one tile lights it in the others.
#[gpui::test]
fn a_month_pointed_at_is_lit_on_every_tile(cx: &mut TestAppContext) {
    const COUNTED: &str = "SELECT make_date(2026, 9 + id % 3, 1) AS month, count(*) AS refunds \
                           FROM sales.refunds GROUP BY 1 ORDER BY 1";
    const LARGEST: &str = "SELECT make_date(2026, 9 + id % 3, 1) AS month, max(amount) AS largest \
                           FROM sales.refunds GROUP BY 1 ORDER BY 1";
    let (shell, _sent, cx) = shop_converse("sqz_window_dash_echo", cx);
    let (questions, view) = views(&shell, cx);
    click("rail-questions", cx);
    keep_drawn(&questions, COUNTED, "By month", cx);
    keep_drawn(&questions, LARGEST, "Largest", cx);
    click("rail-dashboards", cx);
    new_blank(cx);
    click("put-1", cx);
    click("put-2", cx);
    read(&view, 2, cx);
    click("dashboard-done", cx);
    until(cx, "it to be kept", |cx| {
        view.read_with(cx, |view, _| view.all().len() == 1 && !view.editing())
    });
    let lit = |cx: &mut VisualTestContext| {
        ["same-tile-1", "same-tile-2"].map(|tile| cx.debug_bounds(tile).is_some())
    };
    assert_eq!(lit(cx), [false, false]);
    let mark = cx.debug_bounds("mark-1-0").unwrap();
    cx.simulate_mouse_move(mark.center(), None, Modifiers::none());
    cx.run_until_parked();
    // Never the one the pointer is on.
    let [first, second] = lit(cx);
    assert!(first != second, "{first} {second}");
    cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(lit(cx), [false, false]);
}
