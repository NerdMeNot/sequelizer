//! The cheaper of two models answering first, in a whole work window: two
//! tries that agree are believed, and the stronger takes over where they
//! don't, where it can't write one, and where what it wrote is wrong.

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;
use sequelizer_store::{KeyFrom, Tier};

use super::converse::{audited, in_converse, runs_reads, settled};
use super::{asks, click, describes_the_shop, shop_answered, until, wait};
use crate::local::Local;
use crate::shell::Shell;
use crate::shell::assistant::Assistant;

const CHEAP: &str = "compatible/claude-haiku-5-5";
const STRONG: &str = "compatible/claude-sonnet-5-5";
const COUNT: &str = "SELECT count(*) AS refunds FROM sales.refunds";
/// The same figure, worked out another way.
const IDS: &str = "SELECT count(id) AS n FROM sales.refunds";
const SOME: &str = "SELECT count(*) AS refunds FROM sales.refunds WHERE status = 9";
const BROKEN: &str = "SELECT count(nothing_here) FROM sales.refunds";
const ASKED: &str = "How many refunds are there?";

/// A model that writes `first` and then `second` as the cheaper one, and
/// counts them all as the stronger; `said` of the cheaper one's rows.
fn writes(
    first: &'static str,
    second: &'static str,
    said: &'static str,
) -> impl Fn(&str) -> String + Send + 'static {
    let tries = AtomicUsize::new(0);
    move |asked| {
        let cheap = asked.contains("claude-haiku");
        if asked.contains("careful data analyst") {
            let sql = match (cheap, tries.load(Ordering::SeqCst)) {
                (false, _) => COUNT,
                (true, before) => {
                    tries.fetch_add(1, Ordering::SeqCst);
                    if before == 0 { first } else { second }
                }
            };
            format!("measure: refunds | sales.refunds\n```sql\n{sql}\n```")
        } else if asked.contains("Answer the question from these rows") {
            if cheap { said } else { "There are 20 refunds." }.to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
}

type Window<'a> = (
    Entity<Shell>,
    Entity<Assistant>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    &'a mut VisualTestContext,
);

/// Converse on a shop whose two models answer as `reply` does, the
/// cheaper first.
fn tiered<'a>(
    name: &'static str,
    reply: impl Fn(&str) -> String + Send + 'static,
    unasked: bool,
    cx: &'a mut TestAppContext,
) -> Window<'a> {
    let (shell, sent, cx) = in_converse(shop_answered(name, AiAccess::Read, reply, cx));
    let keeping = cx.read(|cx| {
        cx.global::<Local>().ask(|store| {
            let served = store.ai_providers().unwrap().remove(0);
            let check = served.checked.unwrap();
            let address = served.address.as_deref();
            store
                .keep_ai_provider("compatible", KeyFrom::None, address, &check)
                .unwrap();
            store.set_ai_job_model("answers", STRONG).unwrap();
            store.set_ai_first_model("answers", CHEAP).unwrap();
            store.set_ai_tier("answers", Some(Tier::First)).unwrap();
        })
    });
    wait(keeping).unwrap();
    if unasked {
        runs_reads(&shell, name, cx);
    }
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assistant.update(cx, |a, cx| a.refresh(cx));
    until(cx, "both models", |cx| {
        assistant.read_with(cx, |a, _| {
            a.who_answers().as_deref() == Some("Haiku, then Sonnet")
        })
    });
    (shell, assistant, sent, cx)
}

fn by(assistant: &Entity<Assistant>, cx: &VisualTestContext) -> (String, bool) {
    assistant.read_with(cx, |a, _| {
        let (model, stronger) = a.answered_by().unwrap();
        (model.to_owned(), stronger)
    })
}

fn asked_of(model: &str, sent: &std::sync::Mutex<Vec<String>>) -> usize {
    let sent = sent.lock().unwrap();
    sent.iter().filter(|text| text.contains(model)).count()
}

/// Two queries that come to the same rows are believed, and the stronger
/// model is asked only once the person presses for it; it then answers
/// the rest of the conversation, until who answers is picked again.
#[gpui::test]
fn two_tries_that_agree_are_believed(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_agree";
    let reply = writes(COUNT, IDS, "There are 20 refunds.");
    let (shell, assistant, sent, cx) = tiered(NAME, reply, true, cx);
    asks(&shell, ASKED, cx);
    settled(&shell, cx);
    cx.run_until_parked();
    assert_eq!(by(&assistant, cx), (CHEAP.to_owned(), false));
    assert_eq!(asked_of("claude-sonnet", &sent), 0);
    assert_eq!(
        asked_of("claude-haiku", &sent),
        3,
        "two tries and its words"
    );
    let trail = assistant.read_with(cx, |a, _| a.trail());
    assert!(
        trail.iter().any(|step| step.contains("a second time")),
        "{trail:?}"
    );
    // The query shown runs as any does; the other is said to be one.
    let how: Vec<String> = audited(NAME, cx).into_iter().map(|(.., how)| how).collect();
    assert_eq!(
        how.iter().filter(|how| how.contains("to compare")).count(),
        1,
        "{how:?}"
    );

    click("ask-stronger", cx);
    settled(&shell, cx);
    cx.run_until_parked();
    assert_eq!(by(&assistant, cx), (STRONG.to_owned(), true));
    assert!(cx.debug_bounds("ask-stronger").is_none(), "it has answered");
    let haikus = asked_of("claude-haiku", &sent);
    asks(&shell, "And how many orders?", cx);
    settled(&shell, cx);
    assert_eq!(by(&assistant, cx), (STRONG.to_owned(), true), "it stays");
    assert_eq!(asked_of("claude-haiku", &sent), haikus);

    click("converse-model", cx);
    until(cx, "the menu", |cx| cx.debug_bounds("tier-first").is_some());
    click("tier-cheaper", cx);
    until(cx, "the cheaper alone", |cx| {
        assistant.read_with(cx, |a, _| a.who_answers().as_deref() == Some("Haiku"))
    });
    let sonnets = asked_of("claude-sonnet", &sent);
    asks(&shell, ASKED, cx);
    settled(&shell, cx);
    assert_eq!(by(&assistant, cx), (CHEAP.to_owned(), false));
    assert_eq!(asked_of("claude-sonnet", &sent), sonnets, "never moves up");
}

/// Two queries that come to other rows are not: the stronger model answers
/// from the start, and the steps say why and what each cost.
#[gpui::test]
fn two_tries_that_differ_go_to_the_stronger(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_differ";
    let reply = writes(COUNT, SOME, "There are 20 refunds.");
    let (shell, assistant, _sent, cx) = tiered(NAME, reply, true, cx);
    asks(&shell, ASKED, cx);
    settled(&shell, cx);
    cx.run_until_parked();
    assert_eq!(by(&assistant, cx), (STRONG.to_owned(), true));
    let trail = assistant.read_with(cx, |a, _| a.trail());
    assert_eq!(trail[0], "Haiku answered twice, side by side");
    assert_eq!(
        trail[1],
        "The two gave different numbers, so Sonnet took over"
    );
    let each = assistant.read_with(cx, |a, _| a.by_each()).unwrap();
    assert!(each.starts_with("Haiku $0.00"), "{each}");
    assert!(each.contains(", Sonnet $0.00"), "{each}");
}

/// One that the server refuses time and again is not waited for.
#[gpui::test]
fn queries_refused_again_and_again_go_to_the_stronger(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_refused";
    let (shell, assistant, _sent, cx) = tiered(NAME, writes(BROKEN, BROKEN, ""), true, cx);
    asks(&shell, ASKED, cx);
    settled(&shell, cx);
    assert_eq!(by(&assistant, cx), (STRONG.to_owned(), true));
    let trail = assistant.read_with(cx, |a, _| a.trail());
    assert!(trail[1].ends_with("so Sonnet took over"), "{trail:?}");
    assert_eq!(assistant.read_with(cx, |a, _| a.put_right()), 0);
}

/// Where each query waits for Run it is asked once; held against the
/// question once run and found wrong, the stronger model's waits again.
#[gpui::test]
fn a_query_found_wrong_is_written_by_the_stronger(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_wrong";
    let reply = writes(SOME, SOME, "WRONG: it counts only those with status 9");
    let (shell, assistant, sent, cx) = tiered(NAME, reply, false, cx);
    asks(&shell, ASKED, cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
    settled(&shell, cx);
    assert_eq!(
        asked_of("claude-haiku", &sent),
        1,
        "nothing to compare with"
    );
    assert_eq!(asked_of("claude-sonnet", &sent), 0);
    click("ask-run", cx);
    until(cx, "the stronger", |cx| by(&assistant, cx).1);
    settled(&shell, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("ask-run").is_some(), "it waits for Run");
    assert_eq!(asked_of("claude-sonnet", &sent), 1);
}

/// Where the month's limit keeps the stronger model from being asked, the
/// answer stands and says it isn't sure.
#[gpui::test]
fn an_answer_it_isnt_sure_of_says_so(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_limit";
    let reply = writes(COUNT, SOME, "There are 20 refunds.");
    let (shell, assistant, sent, cx) = tiered(NAME, reply, true, cx);
    let limiting = cx.read(|cx| {
        cx.global::<Local>()
            .ask(|store| store.set_ai_limit_usd(0.000_001).unwrap())
    });
    wait(limiting).unwrap();
    asks(&shell, ASKED, cx);
    settled(&shell, cx);
    cx.run_until_parked();
    assert_eq!(by(&assistant, cx), (CHEAP.to_owned(), false));
    assert_eq!(asked_of("claude-sonnet", &sent), 0);
    let note = assistant.read_with(cx, |a, _| a.note()).unwrap();
    assert!(
        note.starts_with("Haiku wasn\u{2019}t sure of this."),
        "{note}"
    );
}

/// Stopped while both tries are under way, neither goes on.
#[gpui::test]
fn stop_ends_both_tries(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_tier_stop";
    let reply = writes(COUNT, SOME, "There are 20 refunds.");
    let (shell, assistant, sent, cx) = tiered(NAME, reply, true, cx);
    asks(&shell, ASKED, cx);
    until(cx, "a request", |_| asked_of("claude-haiku", &sent) > 0);
    assistant.update(cx, Assistant::stop);
    cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert!(!assistant.read_with(cx, |a, _| a.busy()));
    assert_eq!(asked_of("claude-sonnet", &sent), 0);
}
