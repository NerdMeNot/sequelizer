//! The phases, as tasks: reading (split by the model, matched here),
//! writing and checking, and running. Each updates the newest turn as it
//! goes, so the panel shows where it has got to.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AsyncApp, Task, WeakEntity};
use sequelizer_ai::{Conversation, Gateway, Spend, Stepped, Trouble};
use sequelizer_context::ask::{self, Outcome};
use sequelizer_engine::plan::Explain;
use sequelizer_pg::Limits;
use sequelizer_store::{Actor, Audit, Scope};

use super::{Asking, Grounds, Phase, Ran, Session, Step, environment_of};
use crate::ai;
use crate::io::Io;
use crate::local::Local;
use crate::shell::assistant::{
    Asked, Assistant, State, Tables, fail, open_reader, record_spend, settings_for, withheld,
};

mod compare;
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
    let session = session_of(this, asked, gateway, question, cx)?;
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
    let (_, stepped) = one_shot(&session, ask::SPLIT_RULES, asking(&request), None, cx).await;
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
        "Split your question",
        started,
        stepped.spend,
        cx,
    )
    .await;
    let Some(split) = ask::read_split(&stepped.text).filter(|split| split.data) else {
        drop_asking(this, cx);
        return None;
    };
    let matched = Instant::now();
    let reading = ask::read(&split, &session.grounds.ground(&session.catalog));
    let reading = propose(this, &session, reading, cx).await;
    let phase = this
        .update(cx, |assistant, cx| {
            let missing = reading
                .parts
                .iter()
                .position(|p| p.outcome == Outcome::Missing);
            let asking = assistant.asking_mut()?;
            asking.trail.push(Step {
                what: "Matched on this Mac".into(),
                ms: millis(matched),
                tokens: 0,
            });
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
            earlier: assistant.carried_before().into(),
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
/// a part nothing holds for stays unmatched, and the person is asked.
async fn propose(
    this: &WeakEntity<Assistant>,
    session: &Session,
    mut reading: ask::Reading,
    cx: &mut AsyncApp,
) -> ask::Reading {
    let ground = session.grounds.ground(&session.catalog);
    let missing: Vec<(usize, &ask::Part)> = reading
        .parts
        .iter()
        .enumerate()
        .filter(|(_, part)| part.outcome == Outcome::Missing)
        .collect();
    if missing.is_empty() {
        return reading;
    }
    this.update(cx, |assistant, cx| {
        assistant.update_turn(cx, |turn| {
            turn.state = State::Working("Looking for what your words mean here…");
        });
    })
    .ok();
    let started = Instant::now();
    let request = ask::propose_request(&session.question, &missing, &ground);
    let (_, stepped) = one_shot(session, ask::PROPOSE_RULES, asking(&request), None, cx).await;
    let Ok(stepped) = stepped else {
        return reading;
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
    let mut guessed: Vec<(String, sequelizer_context::Name)> = Vec::new();
    for proposal in &proposals {
        let checked = match &proposal.value {
            Some(value) if session.runs() => {
                let probe = sequelizer_pg::values::value_probe(
                    (
                        &proposal.table.schema,
                        &proposal.table.table,
                        &proposal.column,
                    ),
                    value,
                );
                match probe_found(this, session, &probe, cx).await {
                    Some(true) => true,
                    // Not there, or it couldn't be read: not proposed.
                    Some(false) | None => continue,
                }
            }
            Some(_) => false,
            None => true,
        };
        let words = reading
            .parts
            .get(proposal.part)
            .map_or("", |part| &*part.words);
        let meaning = proposal.meaning(words, checked);
        if !kept.iter().any(|(p, _)| *p == proposal.part) {
            guessed.push((
                format!("“{words}” read as {}", meaning.chip),
                proposal.table.clone(),
            ));
        }
        kept.push((proposal.part, meaning));
    }
    note_guesses(this, guessed, cx);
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
    reading
}

/// What was assumed goes to the Atlas's "The AI keeps guessing", kept with
/// the database's facts: the words and the meaning taken, never a value
/// read.
fn note_guesses(
    this: &WeakEntity<Assistant>,
    guessed: Vec<(String, sequelizer_context::Name)>,
    cx: &AsyncApp,
) {
    if guessed.is_empty() {
        return;
    }
    let Some(key) = this
        .read_with(cx, |assistant, _| {
            assistant.place.as_ref().map(|p| p.knowledge.clone())
        })
        .ok()
        .flatten()
    else {
        return;
    };
    cx.update(|cx| {
        // A failure only costs the Map one line: nothing waits on it.
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &key.0,
                database: &key.1,
            };
            let at = std::time::SystemTime::now();
            for (subject, table) in &guessed {
                store.note_guess(scope, subject, Some(table), at).ok();
            }
        });
    });
}

/// Whether a proposed value is in the data: one row or none, through the
/// AI's read-only session, audited. Nothing of it goes to a model.
async fn probe_found(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sql: &str,
    cx: &mut AsyncApp,
) -> Option<bool> {
    read_for(
        this,
        session,
        (sql, 1, "to check a proposed value is there"),
        cx,
    )
    .await
    .ok()
    .map(|rows| !rows.rows.is_empty())
}

/// Writes the query from the settled reading, fills in its values and
/// has the planner check it; a refused query goes back with the planner's
/// words, at most [`RETRIES`] times. Ends waiting for Run.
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
            let ground = session.grounds.ground(&session.catalog);
            let request = ask::write_request(
                &session.question,
                &asking.reading,
                &ground,
                (&session.engine, &session.earlier),
            );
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
    let mut last = String::new();
    for attempt in 0..=RETRIES {
        let started = Instant::now();
        let (back, stepped) = one_shot(session, ask::WRITE_RULES, conversation, None, cx).await;
        conversation = back.unwrap_or_default();
        let stepped = match stepped {
            Ok(stepped) => stepped,
            Err(trouble) => {
                let settings = settings_for(&trouble, &session.model);
                return fail(trouble, settings);
            }
        };
        let what = if attempt == 0 {
            "Wrote the query"
        } else {
            "Wrote it again"
        };
        record(this, session, what, started, stepped.spend, cx).await;
        let Some(written) = ask::sql_of(&stepped.text) else {
            last = "it didn't answer with a query".into();
            conversation.ask(
                "That isn't one read-only query. Answer with the query alone, in one ```sql block.",
            );
            continue;
        };
        let sql = match ask::fill(&written, &values) {
            Ok(sql) => sql,
            Err(why) => {
                last = why.to_string();
                conversation.ask(&format!(
                    "That can't be used: {why}. Write the query again, with the values as :v1, :v2."
                ));
                continue;
            }
        };
        set_phase(this, Phase::Checking, "Checking it…", cx);
        let checked = Instant::now();
        match check(this, session, &sql, cx).await {
            Ok(()) => {
                let planned = Step {
                    what: format!("Planned on {}", session.on).into(),
                    ms: millis(checked),
                    tokens: 0,
                };
                ready(this, planned, (attempt, &sql, &written), cx);
                return State::Done;
            }
            Err(error) => {
                // The planner's words may quote a value: it goes back by name.
                let said = ask::redact(&error, &values);
                this.update(cx, |assistant, _| {
                    if let Some(asking) = assistant.asking_mut() {
                        asking.trail.push(Step {
                            what: format!("The planner refused it: {said}").into(),
                            ms: millis(checked),
                            tokens: 0,
                        });
                    }
                })
                .ok();
                conversation.ask(&ask::fix_request(&written, &said));
                last = said;
            }
        }
    }
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.phase = Phase::Failed;
            asking.why = Some(format!("The query couldn't be put right: {last}").into());
        }
        cx.notify();
    })
    .ok();
    State::Done
}

/// Runs the checked query through the AI's read-only session, then has the
/// model say what the rows answer, where the connection sends rows.
pub(super) async fn run(
    this: &WeakEntity<Assistant>,
    session: &Session,
    by: &'static str,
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
    let read = read_for(this, session, (&sql, SHOWN_ROWS, by), cx).await;
    let rows = match read {
        Ok(rows) => rows,
        Err(why) => {
            failed(this, &format!("It didn't run: {why}"), cx);
            return State::Done;
        }
    };
    let shape = ask::shape::shape(&rows.columns, &rows.rows);
    let ran = Ran {
        columns: rows.columns,
        rows: rows.rows,
        more: rows.more,
        withheld: rows.withheld,
        ms: millis(started),
        shape,
        before: None,
    };
    let ran = Ran {
        before: compare::before(this, session, &ran, cx).await,
        ..ran
    };
    let count = ran.rows.len();
    let summary_request = summary_request(session, sent_now(this, session, cx), &ran);
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(Step {
                what: format!("Ran on {}: {}", session.on, rows_said(count, ran.more)).into(),
                ms: ran.ms,
                tokens: 0,
            });
            asking.ran = Some(ran);
        }
        cx.notify();
    })
    .ok();
    let Some(request) = summary_request else {
        set_phase(this, Phase::Done, "", cx);
        return State::Done;
    };
    set_phase(this, Phase::Summing, "Reading the rows…", cx);
    let started = Instant::now();
    let (heard, hearing) = tokio::sync::mpsc::unbounded_channel();
    let listening = listen(this, hearing, cx);
    let (_, stepped) = one_shot(
        session,
        ask::SUMMARY_RULES,
        asking(&request),
        Some(heard),
        cx,
    )
    .await;
    listening.await;
    match stepped {
        Ok(stepped) => {
            record(
                this,
                session,
                "Said what the rows answer",
                started,
                stepped.spend,
                cx,
            )
            .await;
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
        }
        // The rows stand without a sentence.
        Err(_) => set_phase(this, Phase::Done, "", cx),
    }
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
    let count = ran.rows.len();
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
                &ran.columns,
                ran.rows.get(..count.min(sent_rows)).unwrap_or_default(),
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

/// Sends one request on its own, with `rules` as the preamble and no tools.
async fn one_shot(
    session: &Session,
    rules: &str,
    conversation: Conversation,
    heard: Option<tokio::sync::mpsc::UnboundedSender<Box<str>>>,
    cx: &AsyncApp,
) -> (Option<Conversation>, Result<Stepped, Trouble>) {
    let stepping = cx.update(|cx| {
        ai::step(
            cx.global::<Io>(),
            &session.gateway,
            session.vendor,
            conversation,
            (Arc::from(rules), Arc::from([])),
            heard,
        )
    });
    stepping.await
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
    let tokens = spend
        .input_tokens
        .unwrap_or(0)
        .saturating_add(spend.output_tokens.unwrap_or(0));
    this.update(cx, |assistant, _| {
        if let Some(turn) = assistant.turns.last_mut() {
            turn.spend = turn.spend.plus(spend);
            if let Some(asking) = turn.ask.as_mut() {
                asking.trail.push(Step {
                    what: what.into(),
                    ms: millis(started),
                    tokens,
                });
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
) -> Result<(), String> {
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
                .map(|_| ())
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
        Some(planning) => planning.await.map(|_| ()).map_err(|e| e.to_string()),
        None => Err(crate::ai_reader::gone().to_string()),
    };
    let outcome = match &planned {
        Ok(()) => "ok, planned".to_owned(),
        Err(error) => format!("refused or failed: {error}"),
    };
    audit(session, &format!("EXPLAIN {sql}"), &outcome, cx).await;
    planned
}

/// At most `rows` rows of `sql`, through the AI's read-only session,
/// audited with `why` it was read.
async fn read_for(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (sql, most, why): (&str, u32, &str),
    cx: &mut AsyncApp,
) -> Result<sequelizer_pg::Rows, String> {
    open_reader(this, cx).await?;
    let personal = withheld(this, session.rules.privacy.personal, cx).await?;
    let reading = this
        .read_with(cx, |assistant, _| {
            assistant.reader.as_ref().map(|reader| {
                reader.read(
                    sql,
                    (session.rules.access, &session.rules.scope),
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
    audit(session, sql, &outcome, cx).await;
    read
}

async fn audit(session: &Session, sql: &str, outcome: &str, cx: &AsyncApp) {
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
                    actor: Actor::Ai,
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

/// Draws the summary's words as they arrive, at most twenty times a second.
fn listen(
    this: &WeakEntity<Assistant>,
    mut hearing: tokio::sync::mpsc::UnboundedReceiver<Box<str>>,
    cx: &AsyncApp,
) -> Task<()> {
    const FRAME: std::time::Duration = std::time::Duration::from_millis(50);
    let this = WeakEntity::clone(this);
    cx.spawn(async move |cx| {
        while let Some(first) = hearing.recv().await {
            let mut heard = String::from(first);
            while let Ok(more) = hearing.try_recv() {
                heard.push_str(&more);
            }
            let drawn = this.update(cx, |assistant, cx| {
                if let Some(asking) = assistant.asking_mut() {
                    asking.summary.push_str(&heard);
                }
                assistant.scroll.scroll_to_bottom();
                cx.notify();
            });
            if drawn.is_err() {
                return;
            }
            cx.background_executor().timer(FRAME).await;
        }
    })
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

/// It wasn't a question for figures: the turn goes back to the usual loop.
fn drop_asking(this: &WeakEntity<Assistant>, cx: &mut AsyncApp) {
    this.update(cx, |assistant, _| {
        if let Some(turn) = assistant.turns.last_mut() {
            turn.ask = None;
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
    planned: Step,
    (attempt, sql, written): (usize, &str, &str),
    cx: &mut AsyncApp,
) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(planned);
            asking.fixed = u8::try_from(attempt).unwrap_or(u8::MAX);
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
