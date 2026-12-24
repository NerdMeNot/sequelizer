//! An answer in a whole work window: a query that waits for the person,
//! who sees the rows first and sends them only if they choose to; one that
//! runs without asking; one put right before it is shown; and a word's
//! meaning kept, then taken back.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;
use sequelizer_store::{Actor, Scope};

use super::{asks, click, shop_window, until, wait};
use crate::local::Local;
use crate::shell::Shell;

const SALES: &str = "How much sales is there?";

type Sent = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// The shop's window in Converse, its tables read, the AI allowed `access`.
fn converse<'a>(
    name: &'static str,
    access: AiAccess,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, Sent, &'a mut VisualTestContext) {
    let (shell, sent, cx) = shop_window(name, access, cx);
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

fn settled(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "it settled", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
}

/// Who ran each statement here, newest first, with how it went.
fn audited(name: &'static str, cx: &VisualTestContext) -> Vec<(Actor, String, String)> {
    let asking = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: name,
                database: name,
            };
            store.audit_log(scope, 20).unwrap()
        })
    });
    wait(asking)
        .unwrap()
        .into_iter()
        .map(|entry| {
            (
                entry.actor,
                entry.sql.to_string(),
                entry.outcome.to_string(),
            )
        })
        .collect()
}

#[gpui::test]
fn rows_the_person_reads_stay_theirs_until_they_send_them(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_theirs";
    let (shell, sent, cx) = converse(NAME, AiAccess::SuggestOnly, cx);
    asks(&shell, SALES, cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
    settled(&shell, cx);

    click("ask-run", cx);
    until(cx, "the rows", |cx| {
        cx.debug_bounds("ask-explain").is_some()
    });
    let before = sent.lock().unwrap().len();
    assert!(
        !sent.lock().unwrap().iter().any(|text| text.contains("220")),
        "no figure of theirs went to the model"
    );
    let (actor, sql, how) = audited(NAME, cx).remove(0);
    assert_eq!(actor, Actor::Person);
    assert!(sql.contains("sum(amount)"), "{sql}");
    assert_eq!(how, "ok, 1 row, run by the person");

    click("ask-explain", cx);
    until(cx, "what the model says of them", |_| {
        sent.lock().unwrap().len() > before
    });
    settled(&shell, cx);
    cx.run_until_parked();
    assert!(sent.lock().unwrap().last().unwrap().contains("220"));
    assert_eq!(audited(NAME, cx)[0].0, Actor::Ai);
    assert!(cx.debug_bounds("ask-explain").is_none(), "sent once");
}

/// Where reads run without asking, the query runs as the answer ends.
#[gpui::test]
fn a_query_that_needs_no_leave_runs_by_itself(cx: &mut TestAppContext) {
    use sequelizer_store::Audit;

    const NAME: &str = "sqz_window_converse_unasked";
    let (shell, sent, cx) = converse(NAME, AiAccess::Read, cx);
    let saved = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.id, saved.environment.protection)
    });
    let setting = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: NAME,
                    database: NAME,
                },
                actor: Actor::Person,
                surface: sequelizer_engine::Surface::Work,
                sql: "AI reads",
                question: None,
                approved_by: None,
                outcome: "ok",
            };
            store
                .set_ai_running(saved.0, saved.1, (AiAccess::Read, true), &audit)
                .unwrap();
        })
    });
    wait(setting).unwrap();
    asks(&shell, SALES, cx);
    until(cx, "what the rows say", |_| {
        let sent = sent.lock().unwrap();
        sent.last()
            .is_some_and(|text| text.contains("Answer the question from these rows"))
    });
    settled(&shell, cx);
    assert!(cx.debug_bounds("ask-run").is_none());
}

/// A query the server refuses goes back once, and the person is told.
#[gpui::test]
fn a_refused_query_is_put_right_before_it_waits(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_fixed";
    let (shell, sent, cx) = converse(NAME, AiAccess::Read, cx);
    asks(&shell, "How much sales is there, by carrier?", cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
    settled(&shell, cx);
    assert!(
        sent.lock()
            .unwrap()
            .iter()
            .any(|text| text.contains("does not exist")),
        "the model was told why"
    );
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    assert_eq!(assistant.read_with(cx, |a, _| a.put_right()), 1);

    // "Not this" puts the question back in the box, to ask another way.
    click("ask-not", cx);
    assert!(assistant.read_with(cx, |a, _| a.editing()));
}

/// A guess agreed with is kept as the team's word, and Undo takes it back.
#[gpui::test]
fn a_kept_meaning_can_be_taken_back(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_word";
    let (shell, _sent, cx) = converse(NAME, AiAccess::Read, cx);
    let terms = |cx: &VisualTestContext| {
        let group = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().group.id);
        let asking = cx.read(|cx| {
            cx.global::<Local>().ask(move |store| {
                let key = sequelizer_store::database_key(group);
                let scope = Scope {
                    connection: &key,
                    database: "",
                };
                store.knowledge(scope, None).unwrap().map_or(0, |kept| {
                    let facts = sequelizer_context::facts::read_database(&kept.text);
                    facts.unwrap().terms.len()
                })
            })
        });
        wait(asking).unwrap()
    };
    asks(&shell, SALES, cx);
    until(cx, "the guess", |cx| cx.debug_bounds("guess-yes").is_some());
    settled(&shell, cx);
    click("guess-yes", cx);
    until(cx, "it kept", |cx| terms(cx) == 1);
    click("ask-undo", cx);
    until(cx, "it taken back", |cx| terms(cx) == 0);
    assert!(cx.debug_bounds("ask-undo").is_none());
}

/// A line that doesn't fit here is settled under the answer it touched:
/// kept for this environment alone, the answer made again with it and not
/// asked about again; Undo asks again.
#[gpui::test]
fn a_line_that_differs_is_settled_under_the_answer(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_differs";
    let (shell, sent, cx) = converse(NAME, AiAccess::Read, cx);
    let (group, here) = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.group.id, saved.environment.id)
    });
    let key = sequelizer_store::database_key(group);
    super::staging_in_cents(&key, here, cx);
    let unit = |cx: &VisualTestContext| {
        let (used, unasked) = super::told(&shell, &key, here, cx);
        (used.column("amount").unwrap().unit, unasked)
    };
    let written = |sent: &Sent| {
        let sent = sent.lock().unwrap();
        let queries = sent
            .iter()
            .filter(|s| s.contains("Write one read-only query"));
        queries.count()
    };
    asks(&shell, SALES, cx);
    until(cx, "the question", |cx| {
        cx.debug_bounds("settle-0").is_some()
    });
    settled(&shell, cx);
    assert_eq!(unit(cx).0, None, "not used until it is settled");
    let before = written(&sent);

    click("settle-0", cx);
    until(cx, "it kept", |cx| cx.debug_bounds("settle-undo").is_some());
    settled(&shell, cx);
    assert_eq!(unit(cx), (Some(sequelizer_context::facts::Unit::Money), 0));
    assert_eq!(written(&sent), before + 1, "answered again, once");
    assert!(cx.debug_bounds("settle-0").is_none(), "not asked again");

    click("settle-undo", cx);
    until(cx, "it asked again", |cx| {
        cx.debug_bounds("settle-0").is_some()
    });
    assert_eq!(unit(cx).0, None);
}

/// A new conversation begins from what is here: the busiest table, a saved
/// question gone on from, what Monitor sees.
#[gpui::test]
fn a_conversation_begins_from_what_is_here(cx: &mut TestAppContext) {
    use sequelizer_engine::question::Asks;
    use sequelizer_store::NewQuestion;

    let (shell, sent, cx) = converse("sqz_window_converse_begins", AiAccess::Read, cx);
    let (questions, assistant) = shell.read_with(cx, |s, _| {
        (
            Entity::clone(&s.questions.view),
            Entity::clone(&s.assistant),
        )
    });
    questions.update(cx, |view, cx| {
        let new = NewQuestion {
            name: "Late deliveries".into(),
            asks: Asks {
                sql: "SELECT id FROM sales.refunds WHERE status = 9".into(),
                ..Asks::default()
            },
            ..NewQuestion::default()
        };
        view.save_new(new, |_, _, _| {}, cx);
    });
    until(cx, "the question", |cx| {
        questions.read_with(cx, |view, _| view.all().len() == 1)
    });
    cx.run_until_parked();

    // The table, the question, Monitor, and one on the tables.
    assert!(cx.debug_bounds("converse-starter-3").is_some());
    assert!(cx.debug_bounds("converse-starter-4").is_none());
    click("converse-starter-1", cx);
    until(cx, "what it is about", |cx| {
        assistant.read_with(cx, |a, _| a.about_next().is_some())
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("detach-Late deliveries").is_some());
    click("detach-Late deliveries", cx);
    assert!(assistant.read_with(cx, |a, _| a.about_next().is_none()));

    click("converse-starter-2", cx);
    until(cx, "what Monitor sees", |cx| {
        assistant.read_with(cx, |a, cx| {
            a.composed(cx).starts_with("What is slow right now? ")
        })
    });
    assert!(sent.lock().unwrap().is_empty(), "nothing went by itself");
}
