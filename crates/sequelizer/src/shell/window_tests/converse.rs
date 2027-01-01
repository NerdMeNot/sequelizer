//! An answer in a whole work window: a query that waits for the person,
//! who sees the rows first and sends them only if they choose to; one that
//! runs without asking; one put right before it is shown; and a word's
//! meaning kept, then taken back.

use gpui::{Entity, TestAppContext, VisualTestContext};
use sequelizer_engine::AiAccess;
use sequelizer_store::{Actor, Scope};

use super::{
    asks, click, describes_the_shop, shop_answered, shop_converse, shop_window, until, wait,
};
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
    let window = shop_window(name, access, cx);
    in_converse(window)
}

/// The window in Converse, its tables read.
pub(super) fn in_converse(
    (shell, sent, cx): (Entity<Shell>, Sent, &mut VisualTestContext),
) -> (Entity<Shell>, Sent, &mut VisualTestContext) {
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

/// Lets the AI's reads on the window's connection run without asking.
pub(super) fn runs_reads(shell: &Entity<Shell>, name: &'static str, cx: &VisualTestContext) {
    use sequelizer_store::Audit;

    let saved = shell.read_with(cx, |s, _| {
        let saved = s.saved.as_ref().unwrap();
        (saved.id, saved.environment.protection)
    });
    let setting = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: name,
                    database: name,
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
}

pub(super) fn settled(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "it settled", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
}

/// Who ran each statement here, newest first, with how it went.
pub(super) fn audited(name: &'static str, cx: &VisualTestContext) -> Vec<(Actor, String, String)> {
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
    const NAME: &str = "sqz_window_converse_unasked";
    let (shell, sent, cx) = converse(NAME, AiAccess::Read, cx);
    runs_reads(&shell, NAME, cx);
    asks(&shell, SALES, cx);
    until(cx, "what the rows say", |_| {
        let sent = sent.lock().unwrap();
        sent.last()
            .is_some_and(|text| text.contains("Answer the question from these rows"))
    });
    settled(&shell, cx);
    assert!(cx.debug_bounds("ask-run").is_none());
}

/// A long ranking shows its first ten until the rest is asked for, and a
/// question the answer raises is asked when pressed.
#[gpui::test]
fn a_long_ranking_is_cut_and_leads_to_the_next_question(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_next";
    let (shell, sent, cx) = converse(NAME, AiAccess::Read, cx);
    runs_reads(&shell, NAME, cx);
    asks(&shell, "Refunds by order", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "what to ask next", |cx| {
        let (busy, timed) = assistant.read_with(cx, |a, _| (a.busy(), a.is_timed()));
        assert_eq!(busy, timed, "its time is counted from first to last");
        cx.debug_bounds("ask-next-0").is_some()
    });
    let asked = sent.lock().unwrap().last().unwrap().clone();
    assert!(
        asked.contains("sales.orders: id, note"),
        "what is one step away"
    );
    let cut = cx.debug_bounds("ask-bars-more").unwrap().origin.y;
    click("ask-bars-more", cx);
    assert_ne!(cx.debug_bounds("ask-bars-more").unwrap().origin.y, cut);

    click("ask-next-0", cx);
    until(cx, "it is asked", |_| {
        let sent = sent.lock().unwrap();
        sent.iter().any(|text| {
            text.contains("The question: How many orders are there?")
                || text.contains("How many orders are there?")
                    && text.contains("careful data analyst")
        })
    });
    settled(&shell, cx);
    assert!(!assistant.read_with(cx, |a, _| a.busy()));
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
        let queries = sent.iter().filter(|s| s.contains("careful data analyst"));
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

/// How many requests were sent that hold `words`.
fn told(sent: &Sent, words: &str) -> usize {
    let sent = sent.lock().unwrap();
    sent.iter().filter(|text| text.contains(words)).count()
}

/// The model looks before it answers: in the catalog, then with a query
/// of its own. What it finds is what the answer is made of.
#[gpui::test]
fn a_query_is_looked_into_before_it_is_written(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_looks";
    fn reply(asked: &str) -> String {
        if !asked.contains("careful data analyst") {
            describes_the_shop(asked)
        } else if !asked.contains("\"tool\"") {
            "CALL describe_table {\"table\":\"sales.refunds\"}".to_owned()
        } else if !asked.contains("marker-zq") {
            "CALL run_query {\"sql\":\"SELECT id, note FROM sales.orders LIMIT 3\"}".to_owned()
        } else {
            "measure: sales | sales.refunds.id\n```sql\nSELECT sum(id) AS sales FROM sales.refunds\n```"
                .to_owned()
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    runs_reads(&shell, NAME, cx);
    asks(&shell, SALES, cx);
    until(cx, "what the rows say", |_| {
        told(&sent, "Answer the question from these rows") == 1
    });
    settled(&shell, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let trail = assistant.read_with(cx, |a, _| a.trail());
    for step in [
        "Looked at sales.refunds",
        "Tried a query: 3 rows",
        "Read your question and wrote the query",
    ] {
        assert!(trail.iter().any(|s| s.contains(step)), "{step}: {trail:?}");
    }
}

/// "Back to the first one" has the first one's query to go back to, and
/// not only the last; and a question named as a saved query is sent it.
#[gpui::test]
fn earlier_queries_and_saved_ones_go_with_a_question(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_earlier";
    fn reply(asked: &str) -> String {
        let question = asked.rsplit("The question: ").next().unwrap_or_default();
        if !asked.contains("careful data analyst") {
            describes_the_shop(asked)
        } else if question.contains("big refunds") {
            "measure: refunds | sales.refunds\n```sql\nSELECT count(*) AS big FROM sales.refunds WHERE amount > 1234\n```"
                .to_owned()
        } else {
            "measure: refunds | sales.refunds\n```sql\nSELECT count(*) AS n FROM sales.refunds\n```"
                .to_owned()
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    runs_reads(&shell, NAME, cx);
    let saving = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: NAME,
                database: NAME,
            };
            for (name, sql) in [
                ("Churn", "SELECT 4711 AS churn FROM sales.refunds"),
                ("Rota", "SELECT 815 AS rota FROM sales.refunds"),
            ] {
                store.save_sql(scope, name, sql).unwrap();
            }
        })
    });
    wait(saving).unwrap();
    for question in ["How many big refunds?", "How many refunds?", "And refunds?"] {
        asks(&shell, question, cx);
        settled(&shell, cx);
    }
    assert_eq!(told(&sent, "4711"), 0, "nothing asked for it");
    asks(&shell, "Back to the first, and our churn?", cx);
    settled(&shell, cx);

    let sent = sent.lock().unwrap();
    let last = sent
        .iter()
        .rfind(|text| text.contains("careful data analyst"))
        .unwrap();
    assert!(last.contains("amount > 1234"), "{last}");
    assert!(last.contains("4711") && !last.contains("815"), "{last}");
}

/// Words after a look are often the model's notes to itself: held against
/// the question once, they become the query they were about.
#[gpui::test]
fn notes_after_a_look_are_no_answer(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_notes";
    fn reply(asked: &str) -> String {
        if !asked.contains("careful data analyst") {
            describes_the_shop(asked)
        } else if !asked.contains("\"tool\"") {
            "CALL describe_table {\"table\":\"sales.refunds\"}".to_owned()
        } else if asked.contains("The person sees only that") {
            "```sql\nSELECT sum(amount) AS sales FROM sales.refunds\n```".to_owned()
        } else {
            "Each refund has an amount, so you must add those up.".to_owned()
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    runs_reads(&shell, NAME, cx);
    asks(&shell, SALES, cx);
    until(cx, "what the rows say", |_| {
        told(&sent, "Answer the question from these rows") == 1
    });
    settled(&shell, cx);
}

/// Asks what the data doesn't record of a model that only ever looks:
/// how often it looked, and what the person reads in the end.
fn asks_of_a_looker(
    name: &'static str,
    reply: fn(&str) -> String,
    cx: &mut TestAppContext,
) -> (usize, String) {
    let window = shop_answered(name, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    asks(&shell, "How many VIP customers do we have?", cx);
    settled(&shell, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let said = assistant.read_with(cx, |a, _| a.last_words());
    let sent = sent.lock().unwrap();
    let looking = sent.iter().filter(|text| text.contains("\"tool\""));
    (looking.count(), said)
}

const NO_VIPS: &str = "Nothing here records who is a VIP.";

/// A model that goes round in circles is told to answer with what it has,
/// and says what the data doesn't record.
#[gpui::test]
fn a_model_going_in_circles_is_told_to_answer(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            "data: no".to_owned()
        } else if asked.contains("That was the last look") {
            NO_VIPS.to_owned()
        } else {
            "CALL find_tables {\"words\":\"vip\"}".to_owned()
        }
    }
    let (looked, said) = asks_of_a_looker("sqz_window_converse_circles", reply, cx);
    assert_eq!(said, NO_VIPS);
    assert_eq!(looked, 2, "the second look found it repeating itself");
}

/// A small model can write the call out as words: nobody reads that, and
/// it is reminded once.
#[gpui::test]
fn a_call_written_as_words_is_no_answer(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            return "data: no".to_owned();
        }
        match asked.matches("That was the last look").count() {
            0 => "CALL find_tables {\"words\":\"vip\"}".to_owned(),
            1 => "<tool_call>\n<function=facts>\n</function>\n</tool_call>".to_owned(),
            _ => NO_VIPS.to_owned(),
        }
    }
    let (_, said) = asks_of_a_looker("sqz_window_converse_written", reply, cx);
    assert_eq!(said, NO_VIPS);
}

/// One that always has another place to look is told so at the last step,
/// and the person is told what to do where it still says nothing.
#[gpui::test]
fn a_model_that_never_answers_ends_in_plain_words(cx: &mut TestAppContext) {
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            return "data: no".to_owned();
        }
        let looks = asked.matches("\"tool\"").count();
        format!("CALL find_tables {{\"words\":\"vip{looks}\"}}")
    }
    let (looked, said) = asks_of_a_looker("sqz_window_converse_never", reply, cx);
    assert_eq!(looked, 7);
    assert!(
        said.contains("couldn't find where your data records this"),
        "{said}"
    );
}

/// Where each query waits for the person, the model tries none: it is
/// offered the catalog alone, and refused if it asks all the same.
#[gpui::test]
fn no_query_is_tried_where_the_person_runs_them(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_no_tries";
    fn reply(asked: &str) -> String {
        if !asked.contains("careful data analyst") {
            describes_the_shop(asked)
        } else if asked.contains("can't be tried here") {
            "```sql\nSELECT sum(amount) AS sales FROM sales.refunds\n```".to_owned()
        } else {
            "CALL run_query {\"sql\":\"SELECT note FROM sales.orders\"}".to_owned()
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    asks(&shell, SALES, cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
    settled(&shell, cx);
    assert_eq!(told(&sent, "Runs one SELECT on the database"), 0);
    assert_eq!(told(&sent, "marker-zq"), 0);
}

/// Rows that look wrong are looked into before the person sees them.
#[gpui::test]
fn an_answer_with_no_figure_is_looked_into_again(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_again";
    fn reply(asked: &str) -> String {
        if !asked.contains("careful data analyst") {
            describes_the_shop(asked)
        } else if asked.contains("came back empty") {
            "```sql\nSELECT sum(amount) AS sales FROM sales.refunds\n```".to_owned()
        } else {
            "```sql\nSELECT sum(amount) AS sales FROM sales.refunds WHERE id < 0\n```".to_owned()
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    runs_reads(&shell, NAME, cx);
    asks(&shell, SALES, cx);
    until(cx, "what the rows say", |_| {
        told(&sent, "Answer the question from these rows") == 1
    });
    settled(&shell, cx);
    assert_eq!(told(&sent, "came back empty"), 1, "looked into once");
    assert_eq!(told(&sent, "220"), 1, "the figure that is right");
}

/// A total a join repeats goes back before anything runs; stood by, it is
/// the person's to run.
#[gpui::test]
fn a_total_a_join_repeats_is_checked_before_it_waits(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_repeats";
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") {
            "```sql\nSELECT sum(o.id) AS sales FROM sales.orders o \
             JOIN sales.refunds r ON r.order_id = o.id\n```"
                .to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
    let window = shop_answered(NAME, AiAccess::SuggestOnly, reply, cx);
    let (shell, sent, cx) = in_converse(window);
    asks(&shell, SALES, cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
    settled(&shell, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let trail = assistant.read_with(cx, |a, _| a.trail());
    assert!(
        trail.iter().any(|s| s.contains("Checked the joins")),
        "{trail:?}"
    );
    assert_eq!(
        told(&sent, "once for every row of sales.refunds joined to it"),
        1
    );
}

/// A model that takes no tools still writes the query.
#[gpui::test]
fn a_model_without_tools_writes_without_them(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_no_tools";
    fn reply(asked: &str) -> String {
        if asked.contains("careful data analyst") && asked.contains("find_tables") {
            "FAIL none does not support tools".to_owned()
        } else {
            describes_the_shop(asked)
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, reply, cx);
    let (shell, _sent, cx) = in_converse(window);
    asks(&shell, SALES, cx);
    until(cx, "the query", |cx| cx.debug_bounds("ask-run").is_some());
}

/// An answer stopped halfway is paid for all the same, so it counts; and
/// one asked by rules that are tightened meanwhile doesn't go on by them.
#[gpui::test]
fn a_stopped_answer_counts_and_tighter_rules_stop_one(cx: &mut TestAppContext) {
    const NAME: &str = "sqz_window_converse_stopped";
    fn slowly(asked: &str) -> String {
        std::thread::sleep(std::time::Duration::from_millis(600));
        describes_the_shop(asked)
    }
    fn counted(cx: &VisualTestContext) -> u64 {
        let asking = cx.read(|cx| {
            cx.global::<Local>().ask(|store| {
                let spend = store.ai_spend_since(std::time::UNIX_EPOCH).unwrap();
                spend.by_job.iter().map(|job| job.requests).sum()
            })
        });
        wait(asking).unwrap()
    }
    /// Asks, and gives the request the time to leave.
    fn begin(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        asks(shell, SALES, cx);
        for _ in 0..15 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    let window = shop_answered(NAME, AiAccess::Read, slowly, cx);
    let (shell, _sent, cx) = in_converse(window);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let before = counted(cx);
    begin(&shell, cx);
    assistant.update(cx, crate::shell::assistant::Assistant::stop);
    assert!(!assistant.read_with(cx, |a, _| a.busy()));
    until(cx, "it to be counted", |cx| counted(cx) == before + 1);

    begin(&shell, cx);
    assert!(assistant.read_with(cx, |a, _| a.busy()));
    let id = shell.read_with(cx, |s, _| s.saved.as_ref().unwrap().id);
    let tightening = cx.read(|cx| {
        cx.global::<Local>().ask(move |store| {
            let audit = sequelizer_store::Audit {
                scope: Scope {
                    connection: NAME,
                    database: NAME,
                },
                actor: Actor::Person,
                surface: sequelizer_engine::Surface::Work,
                sql: "AI privacy",
                question: None,
                approved_by: None,
                outcome: "ok",
            };
            let none = sequelizer_engine::AiPrivacy {
                query_text: false,
                sample_rows: 0,
                personal: sequelizer_engine::Personal::Never,
            };
            store.set_ai_privacy(id, none, &audit).unwrap();
        })
    });
    wait(tightening).unwrap();
    let asked = counted(cx);
    shell.update(cx, |s, cx| s.saved_again(cx));
    until(cx, "it to stop", |cx| {
        assistant.read_with(cx, |a, _| !a.busy())
    });
    until(cx, "that one to be counted", |cx| counted(cx) > asked);
}

/// A bar of an answer pressed: the card shows only that instead, with no
/// model asked, and Undo brings the answer back as it was read.
#[gpui::test]
fn an_answer_is_changed_on_its_card(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_card", cx);
    let sql = "SELECT status, count(*) AS refunds FROM sales.refunds GROUP BY status ORDER BY 1";
    asks(&shell, sql, cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    until(cx, "its answer", |cx| {
        assistant.read_with(cx, |a, _| !a.busy()) && cx.debug_bounds("mark-0-0").is_some()
    });
    let told = sent.lock().unwrap().len();
    let before = assistant.read_with(cx, |a, _| a.answered_rows(0));
    assert!(before.len() > 1, "{before:?}");
    click("mark-0-0", cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("answer-offers").is_none(), "esc closes it");
    click("mark-0-0", cx);
    let only = assistant.read_with(cx, |a, _| a.offer_called("Only "));
    click(only.expect("only that one"), cx);
    until(cx, "the change", |cx| {
        assistant.read_with(cx, |a, _| a.answered_rows(0).len() == 1)
    });
    assert_eq!(
        assistant.read_with(cx, |a, _| a.answered_rows(0)),
        before[..1]
    );
    // A follow-up is told that it changed, and never to what.
    let carried = assistant.read_with(cx, |a, _| a.told_of(0));
    assert!(carried.contains("changed this answer"), "{carried}");
    assert!(carried.contains("status = :v1"), "{carried}");

    // Looked into further, one step back at a time: now a figure.
    click("cell-0-1", cx);
    let rows = assistant.read_with(cx, |a, _| a.offer_called("See the rows"));
    click(rows.unwrap(), cx);
    until(cx, "the rows behind it", |cx| {
        assistant.read_with(cx, |a, _| {
            a.answered_rows(0).first().is_some_and(|row| row.len() > 2)
        })
    });
    click("ask-undo-0", cx);
    assert_eq!(
        assistant.read_with(cx, |a, _| a.answered_rows(0)),
        before[..1]
    );
    click("ask-undo-0", cx);
    assert_eq!(assistant.read_with(cx, |a, _| a.answered_rows(0)), before);
    assert!(cx.debug_bounds("ask-undo-0").is_none());

    // "Ask about it" only starts the question.
    click("mark-0-0", cx);
    let ask = assistant.read_with(cx, |a, _| a.offer_called("Ask about it"));
    click(ask.unwrap(), cx);
    let typed = assistant.read_with(cx, crate::shell::assistant::Assistant::composed);
    assert!(typed.starts_with("About "), "{typed}");
    assert_eq!(sent.lock().unwrap().len(), told, "no model was asked");
}

/// ⌥↑ and ⌥↓ go from question to question, and past the last the newest
/// words are followed again.
#[gpui::test]
fn questions_are_stepped_through_by_keys(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_converse_step", cx);
    for _ in 0..3 {
        asks(&shell, "How much sales?", cx);
        settled(&shell, cx);
    }
    cx.run_until_parked();
    let left = |cx: &mut VisualTestContext| cx.debug_bounds("converse-jump").is_some();
    assert!(!left(cx), "it follows the newest");
    cx.simulate_keystrokes("alt-up");
    cx.run_until_parked();
    assert!(left(cx));
    cx.simulate_keystrokes("alt-up alt-up alt-up alt-down alt-down alt-down");
    cx.run_until_parked();
    assert!(!left(cx), "back at the end");
}

/// A question asked on the side knows the conversation, and what is asked
/// next doesn't go on from it, unless it is brought in; kept so on disk.
#[gpui::test]
fn a_question_on_the_side_leaves_the_conversation_where_it_was(cx: &mut TestAppContext) {
    let (shell, sent, cx) = shop_converse("sqz_window_converse_aside", cx);
    let assistant = shell.read_with(cx, |s, _| Entity::clone(&s.assistant));
    let last = |sent: &Sent| sent.lock().unwrap().last().unwrap().clone();
    asks(&shell, "How much sales?", cx);
    settled(&shell, cx);

    let aside = |question: &str, cx: &mut VisualTestContext| {
        assistant.update(cx, |a, cx| a.compose(question, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ask-aside").is_some());
        cx.simulate_keystrokes("ctrl-enter");
        cx.run_until_parked();
        settled(&shell, cx);
    };
    aside("Which zebras?", cx);
    assert!(last(&sent).contains("How much sales?"), "it knows what was");
    assert!(cx.debug_bounds("bring-in-1").is_some());

    asks(&shell, "And yaks?", cx);
    settled(&shell, cx);
    let told = last(&sent);
    assert!(told.contains("How much sales?"), "{told}");
    assert!(!told.contains("zebras"), "{told}");
    assert!(cx.debug_bounds("bring-in-1").is_none(), "it went on");

    aside("Any newts?", cx);
    click("bring-in-3", cx);
    asks(&shell, "And owls?", cx);
    settled(&shell, cx);
    let told = last(&sent);
    assert!(told.contains("newts") && !told.contains("zebras"), "{told}");

    let thread = assistant.read_with(cx, |a, _| a.thread()).unwrap();
    let kept = cx.read(|cx| {
        cx.global::<Local>()
            .ask(move |store| store.thread(thread).unwrap())
    });
    let kept: Vec<bool> = wait(kept).unwrap().iter().map(|turn| turn.aside).collect();
    assert_eq!(kept, [false, true, false, false, false]);
}

/// ⌘F goes from one turn that says the words to the next, and a
/// conversation found by what was said in it opens where that is.
#[gpui::test]
fn what_was_said_is_found(cx: &mut TestAppContext) {
    let (shell, _sent, cx) = shop_converse("sqz_window_converse_find", cx);
    let (list, converse) = shell.read_with(cx, |s, _| {
        (
            Entity::clone(&s.conversations),
            Entity::clone(&s.converse.view),
        )
    });
    for question in ["How much sales?", "Refunds by order?", "How much sales?"] {
        asks(&shell, question, cx);
        settled(&shell, cx);
    }
    let found = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        converse.read_with(cx, |view, _| (0..3).find(|turn| view.is_found(*turn)))
    };
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input("much");
    assert_eq!(found(cx), Some(2), "the newest first");
    cx.simulate_keystrokes("enter");
    assert_eq!(found(cx), Some(0));
    click("found-after", cx);
    assert_eq!(found(cx), Some(2));
    cx.simulate_keystrokes("escape");
    assert_eq!(found(cx), None);

    // From the list, by a word only its second question has.
    click("conversation-new", cx);
    cx.run_until_parked();
    list.update_in(cx, |list, window, cx| {
        list.search_for("BY ORDER", window, cx);
    });
    cx.run_until_parked();
    until(cx, "it to be found", |cx| {
        cx.debug_bounds("conversation-0").is_some()
    });
    click("conversation-0", cx);
    until(cx, "it to be shown", |cx| {
        converse.read_with(cx, |view, _| view.is_found(1))
    });
    list.update_in(cx, |list, window, cx| {
        list.search_for("zebra", window, cx);
    });
    until(cx, "nothing to be listed", |cx| {
        cx.debug_bounds("conversation-0").is_none()
    });
}
