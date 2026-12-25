//! The phases, as tasks: reading (split by the model, matched here),
//! writing and checking, and running. Each updates the newest turn as it
//! goes, so the panel shows where it has got to.

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::{Conversation, Gateway, Spend, Stepped, Trouble};
use sequelizer_context::ask::{self, Outcome};
use sequelizer_engine::AiAccess;
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::Limits;
use sequelizer_store::{Actor, Audit, Scope};

use super::{Asking, Grounds, Nothing, Phase, Ran, Session, Step, Tried, environment_of, taken_as};
use crate::ai;
use crate::charts::Listed;
use crate::io::Io;
use crate::local::Local;
use crate::shell::assistant::own::{CHANGES, Own, too_soon};
use crate::shell::assistant::thinking::{Words, listen};
use crate::shell::assistant::{
    Asked, Assistant, State, Tables, Trace, fail, open_reader, record_spend, settings_for, withheld,
};
use crate::shell::questions::answer_of;
use crate::shell::questions::reader::MOST;
use crate::units;

mod compare;
mod nothing;
mod profile;

/// The most times a query the planner refused goes back to be put right.
const RETRIES: usize = 2;

/// The most rows read for the person to see: the panel shows the first
/// few, and Open in a query tab has them all.
const SHOWN_ROWS: u32 = 200;

/// Reads the newest turn's question in phases. `None` when it isn't a
/// question for figures, or there is nothing to read it against: the
/// usual loop answers it.
pub(in crate::shell::assistant) async fn begin(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    gateway: &Arc<Gateway>,
    question: &str,
    cx: &mut AsyncApp,
) -> Option<State> {
    let own = this
        .read_with(cx, |assistant, _| assistant.turns.last()?.own.clone()) // a cheap reference
        .ok()
        .flatten();
    let Some(session) = session_of(this, asked, gateway, question, cx) else {
        return own.map(|_| too_soon());
    };
    if let Some(own) = own {
        return Some(theirs(this, session, &own, cx).await);
    }
    this.update(cx, |assistant, cx| {
        assistant.start_asking(session.clone());
        assistant.update_turn(cx, |turn| {
            turn.state = State::Working("Reading your question…");
        });
    })
    .ok()?;
    if session.runs()
        && let Some(table) = ask::overview::asks_overview(question, &session.catalog)
    {
        // Owned: the catalog is read again while the overview runs.
        let name = table.name.clone();
        return Some(profile::overview(this, &session, &name, cx).await);
    }
    let started = Instant::now();
    let earlier = Some(&*session.earlier).filter(|e| !e.is_empty());
    // With the tables added to it: they are part of what is asked.
    let request = ask::split_request(&session.question, earlier);
    let (_, stepped) = one_shot(
        this,
        &session,
        ask::SPLIT_RULES,
        asking(&request),
        Words::Unsaid,
        cx,
    )
    .await;
    let stepped = match stepped {
        Ok(stepped) => stepped,
        Err(trouble) => {
            drop_asking(this, cx);
            let settings = settings_for(&trouble, &session.model);
            return Some(fail(trouble, settings));
        }
    };
    record(
        this,
        &session,
        "Read your question",
        started,
        stepped.spend,
        cx,
    )
    .await;
    let Some(split) = ask::read_split(&stepped.text).filter(|split| split.data) else {
        drop_asking(this, cx);
        return None;
    };
    let reading = ask::read(&split, &session.grounds.ground(&session.catalog));
    let (reading, nothing) = propose(this, &session, reading, cx).await;
    if let Some(nothing) = nothing {
        this.update(cx, |assistant, _| {
            if let Some(asking) = assistant.asking_mut() {
                asking.reading = reading;
            }
        })
        .ok()?;
        nothing::say(this, nothing, cx);
        return Some(State::Done);
    }
    let phase = this
        .update(cx, |assistant, cx| {
            let missing = reading
                .parts
                .iter()
                .position(|p| p.outcome == Outcome::Missing);
            let asking = assistant.asking_mut()?;
            asking.phase = if missing.is_some() {
                Phase::Missing
            } else if reading.settled() {
                Phase::Writing
            } else {
                Phase::Choosing
            };
            asking.reading = reading;
            let phase = asking.phase;
            if let Some(part) = missing {
                assistant.ask_meaning(part, cx);
            }
            cx.notify();
            Some(phase)
        })
        .ok()
        .flatten()?;
    if phase == Phase::Writing {
        return Some(write(this, &session, cx).await);
    }
    Some(State::Done)
}

/// What the phases share, or `None` before the catalog is read.
fn session_of(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    gateway: &Arc<Gateway>,
    question: &str,
    cx: &mut AsyncApp,
) -> Option<Session> {
    this.update(cx, |assistant, _| {
        if !matches!(assistant.tables, Tables::Read) || assistant.catalog.is_empty() {
            return None;
        }
        let place = assistant.place.as_ref()?;
        let grounds = Grounds::of(
            &asked.rules,
            &assistant.catalog,
            Arc::clone(&assistant.values),
        );
        let session = Session {
            earlier: assistant
                .carried_before(asked.rules.privacy.query_text)
                .into(),
            turn: assistant.turns.last()?.id,
            question: assistant.about(question).into(),
            gateway: Arc::clone(gateway),
            vendor: asked.vendor,
            model: asked.model.clone(),
            catalog: Arc::clone(&assistant.catalog),
            grounds: Arc::new(grounds),
            rules: asked.rules.clone(),
            on: environment_of(place),
            engine: place.engine.clone(),
            dialect: place.connection.capabilities().dialect,
            label: asked.label.clone(),
            database: asked.database.clone(),
        };
        Some(session)
    })
    .ok()
    .flatten()
}

/// Words that matched nothing are given meanings to propose: the model
/// names a column (and a value, for a condition) from the catalog; each is
/// checked against the catalog, and a value against the data where reads
/// are allowed. The first that holds is assumed, shown as an assumption;
/// a part nothing holds for stays unmatched, and the person is asked,
/// unless every value it could mean is one no row has: that answers it.
async fn propose(
    this: &WeakEntity<Assistant>,
    session: &Session,
    mut reading: ask::Reading,
    cx: &mut AsyncApp,
) -> (ask::Reading, Option<Nothing>) {
    let ground = session.grounds.ground(&session.catalog);
    let missing: Vec<(usize, &ask::Part)> = reading
        .parts
        .iter()
        .enumerate()
        .filter(|(_, part)| part.outcome == Outcome::Missing)
        .collect();
    if missing.is_empty() {
        return (reading, None);
    }
    this.update(cx, |assistant, cx| {
        assistant.update_turn(cx, |turn| {
            turn.state = State::Working("Looking for what your words mean here…");
        });
    })
    .ok();
    let started = Instant::now();
    let request = ask::propose_request(&session.question, &missing, &ground);
    let (_, stepped) = one_shot(
        this,
        session,
        ask::PROPOSE_RULES,
        asking(&request),
        Words::Unsaid,
        cx,
    )
    .await;
    let Ok(stepped) = stepped else {
        return (reading, None);
    };
    let proposals = ask::read_proposals(&stepped.text, &missing, &ground);
    record(
        this,
        session,
        "Proposed what the words mean",
        started,
        stepped.spend,
        cx,
    )
    .await;
    let mut kept: Vec<(usize, ask::Meaning)> = Vec::new();
    let mut refuted: Vec<&ask::Proposal> = Vec::new();
    for proposal in &proposals {
        let words = reading
            .parts
            .get(proposal.part)
            .map_or("", |part| &*part.words);
        let meaning = match &proposal.value {
            Some(value) if session.runs() => {
                let place = (&proposal.table, &*proposal.column);
                match nothing::look(this, session, place, (value, words), cx).await {
                    nothing::Look::There(spelled) => ask::Proposal {
                        table: proposal.table.clone(),
                        column: proposal.column.clone(),
                        value: Some(spelled),
                        ..*proposal
                    }
                    .meaning(words, true),
                    nothing::Look::Nowhere => {
                        refuted.push(proposal);
                        continue;
                    }
                    // It couldn't be read: neither proposed nor said.
                    nothing::Look::Unread => continue,
                }
            }
            value => proposal.meaning(words, value.is_none()),
        };
        kept.push((proposal.part, meaning));
    }
    let nothing = nothing::no_value(this, session, (&reading, &proposals), &refuted, cx).await;
    for (at, part) in reading.parts.iter_mut().enumerate() {
        let mut mine = kept
            .iter()
            .filter(|(p, _)| *p == at)
            .map(|(_, m)| m.clone());
        if let Some(meaning) = mine.next() {
            part.outcome = Outcome::Assumed {
                meaning,
                others: mine.collect(),
            };
        }
    }
    (reading, nothing)
}

/// What the model is sent to write the query.
fn to_write(session: &Session, reading: &ask::Reading) -> String {
    let ground = session.grounds.ground(&session.catalog);
    // A value the question names may stand in the query it is about.
    let earlier = ask::named(&session.earlier, &reading.values());
    ask::write_request(
        &session.question,
        reading,
        &ground,
        (&session.engine, &earlier),
    )
}

/// Writes the query from the settled reading, fills in its values and
/// has the planner check it; a refused query goes back with the planner's
/// words, at most [`RETRIES`] times, the last from a clean start: one that
/// went wrong twice tends to go on as it was. Ends waiting for Run, or with
/// ways on.
pub(super) async fn write(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> State {
    let Some((request, values)) = this
        .update(cx, |assistant, cx| {
            assistant.update_turn(cx, |turn| turn.state = State::Working("Writing the query…"));
            let asking = assistant.asking_mut()?;
            asking.phase = Phase::Writing;
            asking.trail.extend(found(&asking.reading));
            let request = to_write(session, &asking.reading);
            // The values travel with the task, to be filled in after the model answers.
            let values: Vec<Box<str>> =
                asking.reading.values().into_iter().map(Box::from).collect();
            Some((request, values))
        })
        .ok()
        .flatten()
    else {
        return State::Stopped("Closed".into());
    };
    let values: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
    let mut conversation = asking(&request);
    let mut tried = None;
    let mut last = String::new();
    for attempt in 0..=RETRIES {
        if attempt == RETRIES {
            conversation = asking(&format!("{request}\n\nAn earlier try went wrong. {last}"));
        }
        let started = Instant::now();
        let (back, stepped) = one_shot(
            this,
            session,
            ask::WRITE_RULES,
            conversation,
            Words::Unsaid,
            cx,
        )
        .await;
        conversation = back.unwrap_or_default();
        let stepped = match stepped {
            Ok(stepped) => stepped,
            Err(trouble) => {
                let settings = settings_for(&trouble, &session.model);
                return fail(trouble, settings);
            }
        };
        let what = ["Wrote the query"]
            .get(attempt)
            .unwrap_or(&"Wrote it again");
        record(this, session, what, started, stepped.spend, cx).await;
        let Some(written) = ask::sql_of(&stepped.text) else {
            last =
                "That isn't one read-only query. Answer with the query alone, in one ```sql block."
                    .into();
            conversation.ask(&last);
            continue;
        };
        let sql = match ask::fill(&written, &values) {
            Ok(sql) => sql,
            Err(why) => {
                last = why.told(values.len());
                conversation.ask(&last);
                continue;
            }
        };
        set_phase(this, Phase::Checking, "Checking it…", cx);
        let checked = Instant::now();
        match check(this, session, &sql, cx).await {
            Ok(reads) => {
                let planned = Step::done(
                    reads.map_or_else(
                        || "Checked the plan".to_owned(),
                        |rows| {
                            let rows = units::count(rows, "row", "rows");
                            format!("Checked the plan: reads about {rows}")
                        },
                    ),
                    millis(checked),
                );
                ready(this, (planned, reads), (&sql, &written), cx);
                return State::Done;
            }
            Err(error) => {
                // The planner's words may quote a value: it goes back by name.
                let said = ask::redact(&error, &values);
                this.update(cx, |assistant, _| {
                    if let Some(asking) = assistant.asking_mut() {
                        asking.trail.push(Step::refused(&*said, millis(checked)));
                    }
                })
                .ok();
                last = ask::fix_request(&written, &said);
                conversation.ask(&last);
                tried = Some(Tried {
                    sql: sql.into(),
                    said: error.into(),
                });
            }
        }
    }
    gave_up(this, tried, cx);
    State::Done
}

/// No query that works came of it: said, with the last one the server
/// refused for the person to put right.
fn gave_up(this: &WeakEntity<Assistant>, tried: Option<Tried>, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.phase = Phase::Failed;
            // Kept with the thread and told to the model: no value in it.
            asking.why = Some(super::GAVE_UP.into());
            asking.tried = tried;
        }
        cx.notify();
    })
    .ok();
}

/// Runs the checked query through the AI's read-only session, then has the
/// model say what the rows answer, where the connection sends rows.
pub(super) async fn run(
    this: &WeakEntity<Assistant>,
    session: &Session,
    by: Actor,
    cx: &mut AsyncApp,
) -> State {
    set_phase(this, Phase::Running, "Running…", cx);
    let sql: Option<Box<str>> = this
        .read_with(cx, |assistant, _| {
            assistant.turns.last()?.ask.as_ref()?.sql.clone()
        })
        .ok()
        .flatten();
    let Some(sql) = sql else {
        return State::Stopped("Closed".into());
    };
    let started = Instant::now();
    let why = match by {
        Actor::Person => "run by the person",
        Actor::Ai => "run without asking, as set",
    };
    match read_for(this, session, (&sql, SHOWN_ROWS, why), cx).await {
        Ok(rows) => {
            let ms = millis(started);
            answered(this, session, (rows, ms), by == Actor::Person, cx).await
        }
        Err(why) => {
            failed(this, &format!("It didn't run: {why}"), cx);
            State::Done
        }
    }
}

/// The rows of the newest answer, read through the AI's session: drawn,
/// then said in a few words where they may be sent.
async fn answered(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (rows, ms): (sequelizer_engine::result::Rows, u64),
    by_you: bool,
    cx: &mut AsyncApp,
) -> State {
    let listed = Listed::new(rows.columns.into_vec(), rows.rows);
    let ran = Ran {
        more: rows.more,
        withheld: rows.withheld,
        by_you,
        ..Ran::of(listed, ms)
    };
    if nothing::found_none(&ran)
        && let Some(why) = nothing::why(this, session, cx).await
    {
        landed(this, session, ran, cx);
        nothing::say(this, why, cx);
        return State::Done;
    }
    let before = compare::before(this, session, &ran, cx).await;
    let ran = Ran { before, ..ran };
    let most = sent_now(this, session, cx);
    let request = summary_request(session, most, &ran);
    let sent = request
        .as_ref()
        .map_or(0, |_| ran.listed.rows.len().min(most));
    landed(this, session, Ran { sent, ..ran }, cx);
    if let Some(request) = request {
        return sum_up(this, session, &request, cx).await;
    }
    set_phase(this, Phase::Done, "", cx);
    State::Done
}

/// The person's own SQL, as a turn: run as it is. Where the AI may read and
/// rows may be sent, once through its session, for both the person and the
/// model; where that session refuses it or holds a column back, as the
/// person, who sees all of it, and the model none.
async fn theirs(
    this: &WeakEntity<Assistant>,
    session: Session,
    own: &Own,
    cx: &mut AsyncApp,
) -> State {
    let asking = Asking {
        phase: Phase::Running,
        // The turn's own copies, beside what it was sent as.
        sql: Some(own.sql.clone()),
        name: own.name.clone(),
        // What a follow-up is told of it: no value, and nothing at all
        // where query text stays here.
        written: session.rules.privacy.query_text.then(|| own.shape.clone()),
        ..Asking::new()
    };
    let runs = session.runs() && sent_now(this, &session, cx) > 0;
    // The panel keeps its own handle on the session (mostly `Arc`s).
    let held = session.clone();
    this.update(cx, |assistant, cx| {
        assistant.start_asking(held);
        assistant.update_turn(cx, |turn| {
            turn.state = State::Working("Running…");
            turn.ask = Some(asking);
        });
    })
    .ok();
    if own.changes {
        failed(this, CHANGES, cx);
        return State::Done;
    }
    if runs {
        let started = Instant::now();
        let read = read_for(
            this,
            &session,
            (&own.sql, SHOWN_ROWS, "sent by the person"),
            cx,
        )
        .await;
        if let Ok(rows) = read
            && rows.withheld.is_empty()
        {
            let ms = millis(started);
            return answered(this, &session, (rows, ms), false, cx).await;
        }
    }
    run_as_person(this, &session, cx).await
}

/// Runs the checked query as the person, where the AI may run nothing: in
/// the window's read-only session, audited as theirs. No row goes to the
/// model.
pub(super) async fn run_as_person(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> State {
    set_phase(this, Phase::Running, "Running…", cx);
    let ready = this
        .read_with(cx, |assistant, _| {
            let sql = assistant.turns.last()?.ask.as_ref()?.sql.clone()?;
            Some((sql, assistant.own.clone()?)) // the read outlives this look
        })
        .ok()
        .flatten();
    let Some((sql, reader)) = ready else {
        return State::Stopped("Closed".into());
    };
    let read = answer_of(&reader, &sql, None, MOST, cx).await;
    let outcome = match &read {
        Ok(read) => format!(
            "ok, {}, run by the person",
            rows_said(read.listed.rows.len(), read.more)
        ),
        Err(why) => format!("failed: {why}"),
    };
    audit(session, &sql, &outcome, Actor::Person, cx).await;
    match read {
        Ok(read) => {
            let ms = u64::try_from(read.took.as_millis()).unwrap_or(u64::MAX);
            let ran = Ran {
                more: read.more,
                by_you: true,
                ..Ran::of(read.listed, ms)
            };
            landed(this, session, ran, cx);
            set_phase(this, Phase::Done, "", cx);
        }
        Err(why) => failed(this, &format!("It didn't run: {why}"), cx),
    }
    State::Done
}

/// The most rows sent when the person has the model explain them.
const EXPLAINED: u32 = 50;

/// The person sends the newest answer's rows to the model, for this once.
/// They are read again through the AI's own session, which keeps personal
/// columns back: what the person sees may hold them.
pub(super) async fn explain(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> State {
    set_phase(this, Phase::Summing, "Reading the rows…", cx);
    let sql: Option<Box<str>> = this
        .read_with(cx, |assistant, _| {
            assistant.turns.last()?.ask.as_ref()?.sql.clone()
        })
        .ok()
        .flatten();
    let Some(sql) = sql else {
        return State::Stopped("Closed".into());
    };
    let started = Instant::now();
    let why = "for the model to explain, sent by the person";
    let read = read_with(this, session, (&sql, EXPLAINED, why), AiAccess::Read, cx).await;
    let rows = match read {
        Ok(rows) => rows,
        Err(why) => {
            this.update(cx, |assistant, cx| {
                if let Some(asking) = assistant.asking_mut() {
                    asking.phase = Phase::Done;
                    asking.why = Some(format!("The rows weren't sent: {why}").into());
                }
                cx.notify();
            })
            .ok();
            return State::Done;
        }
    };
    let held = Ran {
        more: rows.more,
        withheld: rows.withheld,
        ..Ran::of(
            Listed::new(rows.columns.into_vec(), rows.rows),
            millis(started),
        )
    };
    let count = held.listed.rows.len();
    let Some(request) = summary_request(session, count, &held) else {
        set_phase(this, Phase::Done, "", cx);
        return State::Done;
    };
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            let rows = units::count(many(count), "row", "rows");
            asking.trail.push(Step::done(
                format!("You sent {rows} to the model"),
                millis(started),
            ));
            if let Some(ran) = &mut asking.ran {
                ran.sent = count;
            }
        }
        cx.notify();
    })
    .ok();
    sum_up(this, session, &request, cx).await
}

/// The rows are in: drawn, and said on the trail.
fn landed(this: &WeakEntity<Assistant>, session: &Session, ran: Ran, cx: &mut AsyncApp) {
    let said = match ran.sent {
        0 => format!("Read {}", session.on),
        sent => format!(
            "Read {}. Sent {} to the model",
            session.on,
            units::count(many(sent), "row", "rows")
        ),
    };
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(Step::done(said, ran.ms));
            asking.ran = Some(ran);
            asking.read_at = Some(SystemTime::now());
        }
        assistant.look_for_waits(cx);
        cx.notify();
    })
    .ok();
}

/// Has the model answer from the rows in `request`, its words drawn as
/// they arrive. The rows stand without them.
async fn sum_up(
    this: &WeakEntity<Assistant>,
    session: &Session,
    request: &str,
    cx: &mut AsyncApp,
) -> State {
    set_phase(this, Phase::Summing, "Reading the rows…", cx);
    let started = Instant::now();
    let (_, stepped) = one_shot(
        this,
        session,
        ask::SUMMARY_RULES,
        asking(request),
        Words::Summary,
        cx,
    )
    .await;
    let Ok(stepped) = stepped else {
        set_phase(this, Phase::Done, "", cx);
        return State::Done;
    };
    let what = "Answered from the rows";
    record(this, session, what, started, stepped.spend, cx).await;
    this.update(cx, |assistant, cx| {
        let said = assistant.asking_mut().map(|asking| {
            stepped.text.trim().clone_into(&mut asking.summary);
            asking.phase = Phase::Done;
            told(asking.written.as_deref(), &asking.summary)
        });
        if let Some(said) = said {
            assistant.answered(&said);
        }
        cx.notify();
    })
    .ok();
    State::Done
}

/// How many rows may go to the model now: what this answer started with,
/// or less, had the person turned it down since.
fn sent_now(this: &WeakEntity<Assistant>, session: &Session, cx: &AsyncApp) -> usize {
    let started = session.rules.privacy.sample_rows;
    let now = this
        .read_with(cx, |assistant, _| {
            assistant
                .rules
                .as_ref()
                .map_or(0, |rules| rules.privacy.sample_rows)
        })
        .unwrap_or(0);
    usize::from(started.min(now))
}

/// What the model is told to say what the rows answer: the question, the
/// rows AI privacy lets go, and what code noticed. `None` when no rows go.
fn summary_request(session: &Session, sent_rows: usize, ran: &Ran) -> Option<String> {
    let count = ran.listed.rows.len();
    (sent_rows > 0 && count > 0).then(|| {
        let noticed = ran.shape.noticed();
        let noticed = if noticed.is_empty() {
            String::new()
        } else {
            format!("\n\nNoticed by code:\n- {}", noticed.join("\n- "))
        };
        let noticed = match &ran.before {
            Some(before) => {
                let changes: Vec<String> = ran
                    .listed
                    .columns
                    .iter()
                    .zip(&before.values)
                    .zip(ran.changes())
                    .filter_map(|((column, then), change)| {
                        Some(format!(
                            "{column} was {} then, so the answer is {:+.1} % on it",
                            (*then)?,
                            change?
                        ))
                    })
                    .collect();
                format!(
                    "{noticed}\n\nThe period before ({}), read by code: {}",
                    before.said,
                    changes.join(", ")
                )
            }
            None => noticed,
        };
        format!(
            "The question: {}\n\nThe rows:\n{}{noticed}",
            session.question,
            sequelizer_context::result_text(
                &ran.listed.columns,
                ran.listed
                    .rows
                    .get(..count.min(sent_rows))
                    .unwrap_or_default(),
                ran.more || count > sent_rows,
                &ran.withheld,
            )
        )
    })
}

/// Ends a phase's task: the turn's state, and the panel free again.
pub(super) fn finish(this: &WeakEntity<Assistant>, state: State, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        assistant.asking_task = None;
        assistant.update_turn(cx, |turn| turn.state = state);
        assistant.note_differs(cx);
        assistant.run_unasked(cx);
        assistant.dev_run_asked(cx);
    })
    .ok();
    // Kept again now its rows are in: the version waiting for Run had
    // only the query.
    let keeping = this
        .update(cx, |assistant, cx| assistant.keep_turn(cx))
        .ok()
        .flatten();
    if let Some(keeping) = keeping {
        cx.spawn(async move |_| keeping.await).detach();
    }
    // A question sent meanwhile waited for these rows.
    this.update(cx, Assistant::ask_queued).ok();
}

/// Sends one request on its own, with `rules` as the preamble and no
/// tools: its thinking shown as it arrives, its `words` where they belong.
async fn one_shot(
    this: &WeakEntity<Assistant>,
    session: &Session,
    rules: &str,
    conversation: Conversation,
    words: Words,
    cx: &mut AsyncApp,
) -> (Option<Conversation>, Result<Stepped, Trouble>) {
    // What a step that failed was thinking isn't this one's.
    this.update(cx, |assistant, _| {
        if let Some(turn) = assistant.turns.last_mut() {
            turn.thinking.clear();
        }
    })
    .ok();
    let (heard, hearing) = tokio::sync::mpsc::unbounded_channel();
    let listening = listen(this, hearing, words, cx);
    let stepping = cx.update(|cx| {
        ai::step(
            cx.global::<Io>(),
            &session.gateway,
            session.vendor,
            conversation,
            (Arc::from(rules), Arc::from([])),
            Some(heard),
        )
    });
    let stepped = stepping.await;
    // The sender is gone: what is left is drawn, then it ends.
    listening.await;
    stepped
}

/// A step done: on the trail, its cost on the turn and in the month's spend.
async fn record(
    this: &WeakEntity<Assistant>,
    session: &Session,
    what: &str,
    started: Instant,
    spend: Spend,
    cx: &mut AsyncApp,
) {
    this.update(cx, |assistant, _| {
        if let Some(turn) = assistant.turns.last_mut() {
            turn.spend = turn.spend.plus(spend);
            let thought = std::mem::take(&mut turn.thinking);
            if let Some(asking) = turn.ask.as_mut() {
                asking
                    .trail
                    .push(Step::done(what, millis(started)).thinking(&thought, spend));
            }
        }
    })
    .ok();
    record_spend(session.model.clone(), spend, cx).await;
}

/// The planner's check: through the AI's session where it may read (which
/// also refuses functions that act on the server), else on the person's
/// own connection, in a savepoint, planning only.
async fn check(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sql: &str,
    cx: &mut AsyncApp,
) -> Result<Option<u64>, String> {
    if !session.runs() {
        let explaining = this
            .read_with(cx, |assistant, _| {
                assistant
                    .place
                    .as_ref()
                    // A handle on the window's session, for the plan.
                    .map(|place| place.connection.clone())
            })
            .ok()
            .flatten();
        return match explaining {
            Some(connection) => connection
                .explain(sql.into(), Explain::Plan)
                .await
                .map(|plan| {
                    let steps: Vec<(String, f64)> = plan
                        .steps
                        .iter()
                        .map(|step| {
                            let on = step.target.as_deref().unwrap_or_default();
                            (format!("{} {on}", step.operation), step.estimated_rows)
                        })
                        .collect();
                    let steps = steps.iter().map(|(does, rows)| (does.as_str(), *rows));
                    ask::rows_read(steps, &session.catalog)
                })
                .map_err(|e| e.to_string()),
            None => Err("not connected".into()),
        };
    }
    open_reader(this, cx).await?;
    let planning = this
        .read_with(cx, |assistant, _| {
            assistant
                .reader
                .as_ref()
                .map(|reader| reader.plan(sql, (session.rules.access, &session.rules.scope), None))
        })
        .ok()
        .flatten();
    let planned = match planning {
        Some(planning) => planning
            .await
            .map(|lines| {
                let steps = lines.iter().filter_map(|line| ask::step_of(line));
                ask::rows_read(steps, &session.catalog)
            })
            .map_err(|e| e.to_string()),
        None => Err(crate::ai_reader::gone().to_string()),
    };
    let outcome = match &planned {
        Ok(_) => "ok, planned".to_owned(),
        Err(error) => format!("refused or failed: {error}"),
    };
    audit(session, &format!("EXPLAIN {sql}"), &outcome, Actor::Ai, cx).await;
    planned
}

/// At most `rows` rows of `sql`, through the AI's read-only session,
/// audited with `why` it was read.
async fn read_for(
    this: &WeakEntity<Assistant>,
    session: &Session,
    asked: (&str, u32, &str),
    cx: &mut AsyncApp,
) -> Result<sequelizer_engine::result::Rows, String> {
    read_with(this, session, asked, session.rules.access, cx).await
}

/// As [`read_for`], with `access`: the connection's own, or for one
/// statement what the person's press allows.
async fn read_with(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (sql, most, why): (&str, u32, &str),
    access: AiAccess,
    cx: &mut AsyncApp,
) -> Result<sequelizer_engine::result::Rows, String> {
    open_reader(this, cx).await?;
    let personal = withheld(this, session.rules.privacy.personal, cx).await?;
    let reading = this
        .read_with(cx, |assistant, _| {
            assistant.reader.as_ref().map(|reader| {
                reader.read(
                    sql,
                    (access, &session.rules.scope),
                    Limits::default().with_rows(most),
                    personal,
                )
            })
        })
        .ok()
        .flatten();
    let read = match reading {
        Some(reading) => reading.await.map_err(|e| e.to_string()),
        None => Err(crate::ai_reader::gone().to_string()),
    };
    let outcome = match &read {
        Ok(rows) => format!("ok, {}, {why}", rows_said(rows.rows.len(), rows.more)),
        Err(error) => format!("refused or failed: {error}"),
    };
    audit(session, sql, &outcome, Actor::Ai, cx).await;
    read
}

async fn audit(session: &Session, sql: &str, outcome: &str, actor: Actor, cx: &AsyncApp) {
    // Owned by the store's job.
    let (label, database, question) = (
        session.label.clone(),
        session.database.clone(),
        session.question.clone(),
    );
    let (sql, outcome): (Box<str>, Box<str>) = (sql.into(), outcome.into());
    cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            store
                .audit(&Audit {
                    scope: Scope {
                        connection: &label,
                        database: &database,
                    },
                    actor,
                    surface: sequelizer_engine::Surface::Work,
                    sql: &sql,
                    question: Some(&question),
                    approved_by: None,
                    outcome: &outcome,
                })
                .ok()
        })
    })
    .await;
}

fn set_phase(this: &WeakEntity<Assistant>, phase: Phase, doing: &'static str, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.phase = phase;
        }
        if !doing.is_empty() {
            assistant.update_turn(cx, |turn| turn.state = State::Working(doing));
        }
        cx.notify();
    })
    .ok();
}

fn failed(this: &WeakEntity<Assistant>, why: &str, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.phase = Phase::Failed;
            asking.why = Some(why.into());
        }
        cx.notify();
    })
    .ok();
}

fn many(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// What the question's words were found to be, a step each: the tables
/// picked, then each word that wasn't a plain name.
fn found(reading: &ask::Reading) -> Vec<Step> {
    let tables: Vec<String> = reading.tables().iter().map(ToString::to_string).collect();
    let picked = (!tables.is_empty()).then(|| format!("Picked {}", tables.join(" and ")));
    let read = reading.parts.iter().filter_map(|part| {
        let meaning = part.meaning()?;
        matches!(
            meaning.source,
            ask::Source::Term { .. }
                | ask::Source::Value { .. }
                | ask::Source::Code { .. }
                | ask::Source::Period(_)
        )
        .then(|| format!("“{}” is {}", part.words, taken_as(meaning)))
    });
    picked
        .into_iter()
        .chain(read)
        .map(|said| Step::done(said, 0))
        .collect()
}

/// It wasn't a question for figures: the turn goes back to the usual loop.
fn drop_asking(this: &WeakEntity<Assistant>, cx: &mut AsyncApp) {
    this.update(cx, |assistant, _| {
        if let Some(turn) = assistant.turns.last_mut() {
            // What was done to find that out goes on being said.
            let trail = turn.ask.take().map(|asking| asking.trail);
            let done = trail.into_iter().flatten().map(|step| Trace::Thought {
                said: "Read your question",
                words: step.thought,
                ms: step.ms,
                spend: step.spend,
            });
            turn.trace.extend(done);
        }
        assistant.session = None;
    })
    .ok();
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn rows_said(count: usize, more: bool) -> String {
    match (count, more) {
        (1, false) => "1 row".to_owned(),
        (n, false) => format!("{n} rows"),
        (n, true) => format!("the first {n} rows"),
    }
}

impl Asking {
    /// Whether the newest phase is one the person waits on.
    pub(in crate::shell::assistant) const fn working(&self) -> bool {
        matches!(
            self.phase,
            Phase::Reading | Phase::Writing | Phase::Checking | Phase::Running | Phase::Summing
        )
    }
}

/// What a follow-up is told of a question read in phases: the query as
/// written (values as `:v1`), then what its rows said.
fn told(written: Option<&str>, summary: &str) -> String {
    match written {
        Some(written) => format!("```sql\n{written}\n```\n\n{summary}"),
        None => summary.to_owned(),
    }
}

/// The query passed the planner: it waits for Run.
fn ready(
    this: &WeakEntity<Assistant>,
    (planned, reads): (Step, Option<u64>),
    (sql, written): (&str, &str),
    cx: &mut AsyncApp,
) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(planned);
            asking.reads = reads;
            asking.sql = Some(sql.into());
            asking.written = Some(written.into());
            asking.phase = Phase::Ready;
        }
        assistant.answered(&format!("```sql\n{written}\n```"));
        cx.notify();
    })
    .ok();
}

/// A conversation of one request.
fn asking(request: &str) -> Conversation {
    let mut conversation = Conversation::new();
    conversation.ask(request);
    conversation
}
