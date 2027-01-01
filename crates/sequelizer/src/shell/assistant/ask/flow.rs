//! The phases, as tasks: understanding and writing (the model's, checked
//! here), and running. Each updates the newest turn as it goes, so the
//! conversation shows where it has got to.

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::{Conversation, Effort, Gateway, Spend, Stepped, Trouble};
use sequelizer_context::ask;
use sequelizer_engine::AiAccess;
use sequelizer_engine::chart::{Chart, Look, Rows};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::Limits;
use sequelizer_sql::behind::{Behind, Made};
use sequelizer_store::{Actor, Audit, Scope};

use super::{Asking, Grounds, Looked, Phase, Ran, Session, Step, environment_of, taken_as};
use crate::ai;
use crate::ai_reader::gone as reader_gone;
use crate::charts::events;
use crate::local::Local;
use crate::shell::assistant::exchanges;
use crate::shell::assistant::own::{CHANGES, Own, too_soon};
use crate::shell::assistant::report::THE_ROWS;
use crate::shell::assistant::thinking::{Words, listen};
use crate::shell::assistant::{Asked, Assistant, State, Tables, Trace, open_reader, withheld};
use crate::shell::questions::answer_of;
use crate::shell::questions::reader::MOST;
use crate::units;

mod changed;
mod compare;
mod nothing;
mod profile;
mod saved;
mod tier;
mod write;

pub(in crate::shell::assistant) use tier::Beside;
pub(super) use write::go_on;

/// The most rows read for the person to see: the card shows the first
/// few, and Open in a query tab has them all.
const SHOWN_ROWS: u32 = 200;

/// Answers the newest turn's question from the data. `None` when it isn't
/// a question about what the data holds, or there is nothing to read it
/// against: the usual loop answers it.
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
    let saved = saved::nearest(this, asked, question, cx).await;
    let Some(session) = session_of(this, asked, gateway, (question, saved), cx) else {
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
    write::write(this, &session, true, cx).await
}

/// What the phases share, or `None` before the catalog is read.
fn session_of(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    gateway: &Arc<Gateway>,
    (question, saved): (&str, Arc<[ask::Saved]>),
    cx: &mut AsyncApp,
) -> Option<Session> {
    this.update(cx, |assistant, _| {
        if !matches!(assistant.tables, Tables::Read) || assistant.catalog.is_empty() {
            return None;
        }
        let place = assistant.place.as_ref()?;
        let grounds = Grounds::of(&asked.rules, &assistant.catalog);
        let session = Session {
            earlier: assistant
                .carried_before(asked.rules.privacy.query_text)
                .into(),
            known: assistant.known_before().into(),
            saved,
            turn: assistant.turns.last()?.id,
            question: assistant.about(question).into(),
            gateway: Arc::clone(gateway),
            // The person's own SQL is run as it is. The turn's own copy.
            higher: asked.higher.clone().filter(|_| {
                let newest = assistant.turns.last();
                newest.is_some_and(|turn| turn.own.is_none())
            }),
            vendor: asked.vendor,
            model: asked.model.clone(),
            catalog: Arc::clone(&assistant.catalog),
            grounds: Arc::new(grounds),
            rules: asked.rules.clone(),
            on: environment_of(place),
            tools: write::tools_of(asked),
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
            let by_you = by == Actor::Person;
            // The person's press was for this query, not for another.
            answered(this, session, (rows, ms), (by_you, !by_you), cx).await
        }
        Err(why) if ask::too_slow(&why) => slow(this, session, by == Actor::Person, cx).await,
        // The plan held and the rows didn't: the query is at fault.
        Err(why)
            if by == Actor::Ai && session.higher.is_some() && why != reader_gone().to_string() =>
        {
            if let Some(state) = tier::hand_on(this, session, tier::Why::Refused, cx).await {
                return state;
            }
            failed(this, &format!("It didn't run: {why}"), cx);
            State::Done
        }
        Err(why) => {
            failed(this, &format!("It didn't run: {why}"), cx);
            State::Done
        }
    }
}

/// The query was stopped for taking too long: written again to do less,
/// once.
async fn slow(
    this: &WeakEntity<Assistant>,
    session: &Session,
    by_you: bool,
    cx: &mut AsyncApp,
) -> State {
    let again = this
        .read_with(cx, |assistant, _| {
            let turn = assistant.turns.last()?;
            // The person's own SQL stays theirs.
            Some(turn.ask.as_ref()?.looked == Looked::NotYet && turn.own.is_none())
        })
        .ok()
        .flatten()
        .unwrap_or(false);
    let better = if again {
        let said = "It took too long: writing one that does less".to_owned();
        write::put_right(this, session, said, cx, ask::slow_request).await
    } else {
        write::PutRight::Stands
    };
    match better {
        write::PutRight::Waits => State::Done,
        write::PutRight::Ran(rows, ms) => {
            // It asks for less now: there is nothing to compare it with.
            this.update(cx, Assistant::end_beside).ok(); // or the window closed
            answered(this, session, (rows, ms), (by_you, false), cx).await
        }
        write::PutRight::Stands => {
            failed(this, "It took too long, so it was stopped.", cx);
            State::Done
        }
    }
}

/// The rows of the newest answer, read through the AI's session: drawn,
/// then said in a few words where they may be sent. With `again`, rows
/// code doubts go back to the model first, once.
async fn answered(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (rows, ms): (sequelizer_engine::result::Rows, u64),
    (by_you, again): (bool, bool),
    cx: &mut AsyncApp,
) -> State {
    let checks = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            // The person's own SQL is theirs, and one query is put right once.
            Some(
                asking.written.is_some()
                    && asking.looked == Looked::NotYet
                    && assistant.turns.last()?.own.is_none(),
            )
        })
        .ok()
        .flatten()
        .unwrap_or(false);
    let ran = Ran {
        by_you,
        ..Ran::read(rows, made(this, session, cx), ms)
    };
    let why = if nothing::found_none(&ran) {
        nothing::why(this, session, cx).await
    } else {
        None
    };
    // A value nobody has, or a time with no rows, settles it. That no row
    // meets everything at once may as well be the query's own mistake.
    let settled = why
        .as_ref()
        .is_some_and(|why| !matches!(why.why, ask::nothing::Why::Apart(_)));
    let unsure = if by_you {
        None
    } else {
        tier::doubts(this, session, (&ran, settled), cx).await
    };
    if let Some(why) = unsure
        && let Some(state) = tier::hand_on(this, session, why, cx).await
    {
        return state;
    }
    let better = if again && !settled && unsure.is_none() {
        write::look_again(this, session, &ran, cx).await
    } else {
        None
    };
    if better.is_none()
        && let Some(why) = why
    {
        landed(this, session, ran, cx);
        nothing::say(this, why, cx);
        return State::Done;
    }
    let checks = checks && better.is_none();
    let ran = better.unwrap_or(ran);
    let Some(wrong) = said(this, session, ran, checks, cx).await else {
        return State::Done;
    };
    if session.higher.is_some()
        && let Some(state) = tier::hand_on(this, session, tier::Why::Wrong, cx).await
    {
        return state;
    }
    let said_so = format!("Looked again: {wrong}");
    let right = write::put_right(this, session, said_so, cx, |request, before| {
        ask::wrong_request(request, before, &wrong)
    });
    match right.await {
        write::PutRight::Waits => return State::Done,
        write::PutRight::Ran(rows, ms) => {
            let ran = Ran {
                by_you,
                ..Ran::read(rows, made(this, session, cx), ms)
            };
            said(this, session, ran, false, cx).await;
        }
        // It stands by the query: its rows are said as they are.
        write::PutRight::Stands => {
            let again = this
                .read_with(cx, |assistant, _| {
                    let asking = assistant.turns.last()?.ask.as_ref()?;
                    let ran = asking.ran.as_ref()?;
                    summary_request(session, ran.sent, ran, asking)
                })
                .ok()
                .flatten();
            if let Some(request) = again {
                sum_up(this, session, &request, false, cx).await;
            }
        }
    }
    set_phase(this, Phase::Done, "", cx);
    State::Done
}

/// Draws the rows and has the model say what they answer, where they may
/// be sent. With `checks` it first holds the query against the question:
/// what is wrong with it, if that is what it says.
async fn said(
    this: &WeakEntity<Assistant>,
    session: &Session,
    ran: Ran,
    checks: bool,
    cx: &mut AsyncApp,
) -> Option<String> {
    let before = compare::before(this, session, &ran, cx).await;
    let ran = Ran { before, ..ran };
    let why = changed::why(this, session, &ran, cx).await;
    let most = sent_now(this, session, cx);
    let request = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            let request = summary_request(session, most, &ran, asking)?;
            Some(match &why {
                Some((asked, why)) => request + &ask::why_said(&asked.told(why)),
                None => request,
            })
        })
        .ok()
        .flatten();
    let sent = request
        .as_ref()
        .map_or(0, |_| ran.listed.rows.len().min(most));
    landed(this, session, Ran { sent, ..ran }, cx);
    if let Some((asked, why)) = why {
        changed::show(this, asked, why, cx);
    }
    if let Some(request) = request {
        return sum_up(this, session, &request, checks, cx).await;
    }
    set_phase(this, Phase::Done, "", cx);
    None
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
    // The conversation keeps its own handle on the session (mostly `Arc`s).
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
            return answered(this, &session, (rows, ms), (false, false), cx).await;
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
            this.update(cx, Assistant::answer_why).ok(); // or the window closed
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
    let held = Ran::read(rows, None, millis(started));
    let count = held.listed.rows.len();
    let request = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            summary_request(session, count, &held, asking)
        })
        .ok()
        .flatten();
    let Some(request) = request else {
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
    sum_up(this, session, &request, false, cx).await;
    State::Done
}

/// The rows are in: drawn, and said on the trail.
/// What the columns of the newest answer are, as its query works them out.
pub(super) fn made(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &AsyncApp,
) -> Option<Vec<Made>> {
    let newest = this.read_with(cx, |assistant, _| {
        let sql = assistant.turns.last()?.ask.as_ref()?.sql.as_deref()?;
        Some(Behind::of(session.dialect, sql)?.made())
    });
    // The window closed meanwhile: nothing is drawn.
    newest.ok().flatten()
}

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
        let times = Rows::new(&ran.listed.columns, &ran.listed.rows).times();
        let marked = assistant.place().map_or_else(Vec::new, |place| {
            events::during(&place.knowledge, times, cx)
        });
        if let Some(asking) = assistant.asking_mut() {
            asking.marked = marked;
            asking.trail.push(Step::done(said, ran.ms));
            if ask::asks_pivot(&session.question) {
                asking.look = Some(Look::of(Chart::Pivot));
            }
            asking.ran = Some(ran.drawn_as(asking.look.as_ref()));
            asking.moved_on = false;
            asking.read_at = Some(SystemTime::now());
        }
        assistant.look_for_waits(cx);
        cx.notify();
    })
    .ok();
}

/// Has the model answer from the rows in `request`, its words drawn as
/// they arrive. The rows stand without them. With `checks`, what it finds
/// wrong with the query instead, if it does: then nothing is said yet.
async fn sum_up(
    this: &WeakEntity<Assistant>,
    session: &Session,
    request: &str,
    checks: bool,
    cx: &mut AsyncApp,
) -> Option<String> {
    set_phase(this, Phase::Summing, "Reading the rows…", cx);
    let started = Instant::now();
    let checking = if checks { ask::CHECK_RULES } else { "" };
    let rules = [ask::SUMMARY_RULES, ask::NEXT_RULES, checking].concat();
    let (_, stepped) = one_shot(this, session, &rules, asking(request), Words::Summary, cx).await;
    let Ok(stepped) = stepped else {
        set_phase(this, Phase::Done, "", cx);
        return None;
    };
    let wrong = checks
        .then(|| ask::wrong_in(ask::split_next(&stepped.text).0).map(str::to_owned))
        .flatten();
    let what = if wrong.is_some() {
        "Held the rows against your question"
    } else {
        "Answered from the rows"
    };
    record(this, what, started, stepped.spend, cx);
    if wrong.is_some() {
        this.update(cx, |assistant, _| {
            if let Some(asking) = assistant.asking_mut() {
                asking.summary.clear();
            }
        })
        .ok();
        return wrong;
    }
    // Told once more that it is wrong, after it was put right: said plainly.
    let (text, next) = ask::split_next(&stepped.text);
    let text = ask::wrong_in(text).unwrap_or(text);
    // Owned: they stay with the turn.
    let next: Vec<Box<str>> = next.into_iter().map(Box::from).collect();
    this.update(cx, |assistant, cx| {
        let said = assistant.asking_mut().map(|asking| {
            text.trim().clone_into(&mut asking.summary);
            asking.next = next;
            asking.phase = Phase::Done;
            told(asking.written.as_deref(), &asking.summary)
        });
        if let Some(said) = said {
            assistant.answered(&said);
        }
        cx.notify();
    })
    .ok();
    None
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

/// What the model is told to say what the rows answer: the question, how
/// it was read, the query, the rows AI privacy lets go, and what code
/// noticed. `None` when no rows go.
fn summary_request(
    session: &Session,
    sent_rows: usize,
    ran: &Ran,
    asking: &Asking,
) -> Option<String> {
    let count = ran.listed.rows.len();
    (sent_rows > 0 && count > 0).then(|| {
        let noticed = ran.shape.noticed(units::today());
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
        let noticed = if asking.marked.is_empty() {
            noticed
        } else {
            format!(
                "{noticed}\n\nWhat the team marked as having happened in this time \
                 (say one only where the rows change at it, and never that it was the cause):\n- {}",
                asking.marked.join("\n- ")
            )
        };
        let known = asking.reading.known();
        let read = match asking.reading.lines(&known) {
            lines if lines.is_empty() => lines,
            lines => format!("\n\nHow it was read:\n{lines}"),
        };
        let note = asking
            .note
            .as_ref()
            .map_or_else(String::new, |note| format!("\n\nThe note: {note}"));
        let query = asking.written.as_ref().map_or_else(String::new, |sql| {
            format!("\n\nThe query:\n```sql\n{sql}\n```{}", near(session, sql))
        });
        let before = if session.earlier.trim().is_empty() {
            String::new()
        } else {
            format!(
                "The conversation before:\n{}\n\n",
                session.earlier.trim_end()
            )
        };
        format!(
            "{before}The question: {}{read}{note}{query}{THE_ROWS}{}{noticed}",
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

/// The most tables, and the most columns of each, told for what to ask next.
const NEAR: usize = 6;
const NEAR_COLUMNS: usize = 30;

/// The tables `sql` reads and those they point to, with their columns: what
/// the next question can be about.
fn near(session: &Session, sql: &str) -> String {
    let read = sequelizer_sql::tables_in(
        session.dialect,
        sql,
        &session.catalog,
        &[session.dialect.home_schema()],
    );
    let read: Vec<&sequelizer_context::Table> = read
        .iter()
        .filter_map(|name| session.catalog.get(name))
        .collect();
    // What a key declares, then what is known where none does.
    let known = session.grounds.facts.iter();
    let said = known.filter(|(name, _)| read.iter().any(|table| table.name == *name));
    let beyond = read
        .iter()
        .flat_map(|table| &table.references)
        .map(|to| &to.target)
        .chain(
            said.flat_map(|(_, facts)| &facts.joins)
                .map(|join| &join.to),
        )
        .filter_map(|to| session.catalog.get(to));
    let mut told: Vec<&sequelizer_context::Table> = Vec::with_capacity(NEAR);
    for table in read.iter().copied().chain(beyond) {
        if told.len() < NEAR && !told.iter().any(|t| t.name == table.name) {
            told.push(table);
        }
    }
    if told.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = told
        .iter()
        .map(|table| {
            let columns: Vec<&str> = table
                .columns
                .iter()
                .take(NEAR_COLUMNS)
                .map(|column| &*column.name)
                .collect();
            format!("{}: {}", table.name, columns.join(", "))
        })
        .collect();
    format!("\n\nThe tables given:\n{}", lines.join("\n"))
}

/// Ends a phase's task: the turn's state, and the conversation free again.
pub(super) fn finish(this: &WeakEntity<Assistant>, state: State, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        assistant.asking_task = None;
        assistant.started = None;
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
    // It only puts in words what was found.
    let alone = ai::Told::new(rules, Arc::from([])).with_effort(Effort::Low);
    one_step(this, session, alone, conversation, words, cx).await
}

/// Sends one step with its rules and the tools it may ask for.
async fn one_step(
    this: &WeakEntity<Assistant>,
    session: &Session,
    told: ai::Told,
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
    let asking = exchanges::Asked::new((&told.rules, true), &conversation);
    let stepping = cx.update(|cx| {
        ai::step(
            cx,
            &session.gateway,
            (session.vendor, &session.model),
            conversation,
            told,
            Some(heard),
        )
    });
    let stepped = stepping.await;
    // The sender is gone: what is left is drawn, then it ends.
    listening.await;
    asking.answered(this, &stepped.1, cx);
    stepped
}

/// A step done: on the trail, its cost on the turn.
fn record(
    this: &WeakEntity<Assistant>,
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
