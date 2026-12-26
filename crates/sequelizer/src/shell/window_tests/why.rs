//! "Why did it change?" in a whole work window: from a figure of a
//! question, and by itself under an answer to a question that asks it.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;
use sequelizer_engine::filter::Test;
use sequelizer_engine::question::{Col, Holds, Only};

use super::converse::{in_converse, runs_reads, settled};
use super::dashboards::keep_drawn;
use super::{asks, click, describes_the_shop, shop_answered, shop_converse, until};
use crate::shell::Shell;
use crate::shell::questions::sheet::Extra;
use crate::shell::why::{WhyEvent, WhyView};

/// Twelve refunds in October 2026 and eight in November.
const BY_MONTH: &str = "SELECT make_date(2026, 9 + CASE WHEN id > 12 THEN 2 ELSE 1 END, 1) AS month, \
     count(*) AS refunds FROM sales.refunds GROUP BY 1 ORDER BY 1";

fn found(why: &Entity<WhyView>, cx: &mut VisualTestContext) -> String {
    until(cx, "why it changed", |cx| {
        why.read_with(cx, |why, _| {
            why.found().is_some() || why.failure().is_some()
        })
    });
    why.read_with(cx, |why, _| {
        assert_eq!(why.failure(), None);
        why.found().unwrap().0
    })
}

/// A month pressed says why it isn't what the month before was; a part of
/// that pressed is the question's own filter from then on.
#[gpui::test]
fn a_month_says_why_it_changed(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_why", cx);
    click("rail-questions", cx);
    let view = shell.read_with(cx, |s: &Shell, _| Entity::clone(&s.questions.view));
    keep_drawn(&view, BY_MONTH, "By month", cx);
    // The first month has none before it.
    click("mark-0-0", cx);
    assert_ne!(first_offer(&view, cx), "Why did it change?");
    cx.simulate_keystrokes("escape");
    click("mark-1-0", cx);
    assert_eq!(first_offer(&view, cx), "Why did it change?");
    click("offer-0-0", cx);
    let why = view.read_with(cx, |view, _| view.why()).expect("it opens");
    let said = found(&why, cx);
    assert!(
        said.starts_with("November 2026: 8 refunds, down 4 (33.3%) from October 2026."),
        "{said}"
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("why").is_some());
    // As a press on one of its parts says it.
    let ones = Extra {
        handle: "refunds".into(),
        through: None,
        only: Only {
            col: Col {
                table: 0,
                name: "status".into(),
                type_name: "integer".into(),
            },
            holds: Holds::Fixed(Test::Equals("9".into())),
        },
    };
    why.update(cx, |_, cx| cx.emit(WhyEvent::Pick(Box::new(ones))));
    until(cx, "only that part", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some() && view.why().is_none())
    });
    let rows = view.read_with(cx, |view, _| view.reads().unwrap().1);
    assert_eq!(rows.len(), 1, "two refunds, both in November: {rows:?}");
}

fn first_offer(
    view: &Entity<crate::shell::questions::Questions>,
    cx: &VisualTestContext,
) -> String {
    view.read_with(cx, |view, _| view.first_offer())
        .unwrap_or_default()
}

/// Asked in words, the change is told apart before the model answers, and
/// it answers from that; the log says what was read.
#[gpui::test]
fn asked_why_the_answer_comes_with_it(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_why";
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            format!("measure: refunds | sales.refunds\nwhy: 2026-11-01\n```sql\n{BY_MONTH}\n```")
        } else {
            describes_the_shop(asked)
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    runs_reads(&shell, NAME, cx);
    asks(&shell, "Why were there fewer refunds in November?", cx);
    until(cx, "what the rows say", |_| {
        let sent = sent.lock().unwrap();
        sent.last()
            .is_some_and(|text| text.contains("They ask why it changed"))
    });
    settled(&shell, cx);
    cx.run_until_parked();
    let told = sent.lock().unwrap().last().cloned().unwrap();
    assert!(told.contains("November 2026: 8 refunds, down 4"), "{told}");
    assert!(cx.debug_bounds("why").is_some(), "it stands under the rows");
    click("why-close", cx);
    assert!(cx.debug_bounds("why").is_none());
}

/// What happened is marked from the month pressed, shown on the chart, said
/// where the change is told, and taken off again from its own words.
#[gpui::test]
fn an_event_is_marked_on_the_chart(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_events", cx);
    click("rail-questions", cx);
    let view = shell.read_with(cx, |s: &Shell, _| Entity::clone(&s.questions.view));
    keep_drawn(&view, BY_MONTH, "By month", cx);
    until(cx, "its answer again", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    cx.run_until_parked();
    click("mark-1-0", cx);
    view.update_in(cx, |view, window, cx| {
        assert!(view.take_offered("Mark an event here\u{2026}", window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("event-sheet").is_some());
    // The words have the keyboard, the day is the month's first.
    cx.simulate_input("Prices went up");
    click("event-keep", cx);
    until(cx, "the event on the chart", |cx| {
        cx.run_until_parked();
        cx.debug_bounds("event-1").is_some()
    });
    assert!(cx.debug_bounds("event-sheet").is_none());
    // It is changed or taken off where it is drawn.
    click("event-1", cx);
    assert!(cx.debug_bounds("marked-1").is_some());
    click("event-forget", cx);
    until(cx, "the chart without it", |cx| {
        cx.run_until_parked();
        cx.debug_bounds("event-1").is_none()
    });
}

/// A day far from the rest is said under the chart, and pressed is held
/// against the usual day, not the one before it.
#[gpui::test]
fn what_is_far_from_the_rest_is_held_against_the_usual(cx: &mut TestAppContext) {
    // A refund every other day, and eleven more on the 15th.
    const DAILY: &str = "SELECT date_trunc('day', timestamp '2026-11-01' + interval '1 day' * \
                         CASE WHEN id <= 11 THEN 14 ELSE (id - 12) * 2 END) AS day, \
                         sum(amount) AS refunded FROM sales.refunds GROUP BY 1 ORDER BY 1";
    let (shell, _sent, cx) = shop_converse("sqz_window_outlier", cx);
    click("rail-questions", cx);
    let view = shell.read_with(cx, |s: &Shell, _| Entity::clone(&s.questions.view));
    keep_drawn(&view, DAILY, "By day", cx);
    until(cx, "its answer again", |cx| {
        view.read_with(cx, |view, _| view.reads().is_some())
    });
    cx.run_until_parked();
    click("why-outlier", cx);
    let why = view.read_with(cx, |view, _| view.why()).expect("it opens");
    let said = found(&why, cx);
    // The seven before it had 12.5 to 18.5: 108.5 over fourteen days.
    assert!(
        said.starts_with(
            "15 Nov 2026: 91 refunded, 11.7 times the usual day (14 before it), which had 7.75."
        ),
        "{said}"
    );
}
