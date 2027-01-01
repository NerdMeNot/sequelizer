//! Answering as an analyst would: the model reads the question itself and
//! writes its query, with the catalog to look in, when each table's rows
//! are from and, where reads run without asking, queries of its own to
//! try. Code checks what comes: a value no row has, a query the server
//! refuses, totals a join repeats, rows that look wrong or don't answer
//! what was asked each go back to it, with what was found.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::{Call, Effort, Tool};
use sequelizer_context::ask::period::Day;
use sequelizer_context::ask::reading::How;
use sequelizer_context::ask::{self, Answer, Known, Outcome, Source, Unfilled};
use sequelizer_context::{RUN_QUERY, ToolSpec};
use sequelizer_engine::Running;
use sequelizer_engine::chart::Look;
use sequelizer_sql::{repeats, without_home};

use super::tier;
use super::{
    asking, check, found, millis, nothing, one_step, read_for, ready, record, rows_said, sent_now,
    set_phase,
};
use crate::ai;
use crate::shell::assistant::ask::{
    Asking, GAVE_UP, Looked, Nothing, Phase, Ran, Session, Step, Tried,
};
use crate::shell::assistant::thinking::Words;
use crate::shell::assistant::{
    Asked, Assistant, State, fail, known, limit_reached, look_up, settings_for,
};
use crate::units;

/// The most steps the model takes over one query, looking and writing.
const STEPS: usize = 10;
/// The most queries it answers with before it is given up on.
const TRIES: usize = 4;

/// A query that passed the planner.
struct Written {
    sql: Box<str>,
    /// With its reading's values as `:v1`.
    named: Box<str>,
    reads: Option<u64>,
    planned: Step,
    /// How the question was read for it.
    reading: ask::Reading,
    /// What the person must know to read the answer rightly.
    note: Option<Box<str>>,
    title: Option<Box<str>>,
    /// The chart that answers best, where the rows alone wouldn't say.
    look: Option<Look>,
    /// They ask why the stretch that starts then is another than before.
    asks_why: Option<Day>,
    /// How many answers before it couldn't be used.
    refused: usize,
}

/// What came of a question.
enum Came {
    Query(Box<Written>),
    /// The person says which reading is meant.
    Asks(ask::Reading),
    /// The whole answer, in words.
    Words(String),
    /// It isn't about what the data holds.
    Elsewhere,
    /// It names a value no row has.
    Nothing(ask::Reading, Nothing),
}

/// How a try at a question ended, for holding two against each other.
pub(super) enum Try {
    /// The query, its values filled in.
    Query(Box<str>),
    /// A query, after this many or more before it couldn't be used.
    Refused,
    Asks,
    Words,
    Elsewhere,
    Nothing,
    GaveUp,
    /// The provider failed, or the month's limit was reached.
    Stopped,
}

/// So many answers that couldn't be used, and the one that could is
/// seldom right.
const REFUSED: usize = 2;

impl Try {
    fn of(came: &Result<Came, Ended>) -> Self {
        match came {
            Ok(Came::Query(written)) if written.refused >= REFUSED => Self::Refused,
            // Its own copy: the two queries are held against each other
            // once the one shown has run.
            Ok(Came::Query(written)) => Self::Query(written.sql.clone()),
            Ok(Came::Asks(_)) => Self::Asks,
            Ok(Came::Words(_)) => Self::Words,
            Ok(Came::Elsewhere) => Self::Elsewhere,
            Ok(Came::Nothing(..)) => Self::Nothing,
            Err(Ended::GaveUp(_)) => Self::GaveUp,
            Err(Ended::Stopped(_)) => Self::Stopped,
        }
    }
}

/// Tries the question once more out of sight, to compare.
pub(super) async fn try_it(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Sent,
    cx: &mut AsyncApp,
) -> Try {
    Try::of(&work(this, session, sent, cx).await)
}

/// Why no query came of it.
enum Ended {
    Stopped(State),
    GaveUp(Option<Tried>),
}

/// An answer that can't be used: what the model is told, and the query
/// where the server refused it.
struct Refused {
    told: String,
    tried: Option<Tried>,
}

/// What came of the steps so far.
#[derive(Default)]
struct SoFar {
    tries: usize,
    looked: bool,
    /// An answer in words was held against the question already.
    worded: bool,
    tried: Option<Tried>,
    /// It works, but code doubted it: used if nothing better comes.
    doubted: Option<Box<Written>>,
    /// The values already said to be in no row.
    absent: Vec<Box<str>>,
}

impl SoFar {
    fn end(self, why: impl FnOnce(Option<Tried>) -> Ended) -> Result<Came, Ended> {
        let tried = self.tried;
        self.doubted.map(Came::Query).ok_or_else(|| why(tried))
    }
}

/// When a table's rows are from, read by code: one row of dates.
const TIME_SPAN: ToolSpec = ToolSpec {
    name: "time_span",
    description: "When the oldest and the newest rows of a table are from, by its date and time columns.",
    arguments: &[("table", "The table: schema.table")],
};

/// The tools a query is written with: the catalog's; when a table's rows
/// are from, where the AI may read and rows may be sent; and queries of its
/// own only where they also run without asking, as each would otherwise
/// wait for the person.
pub(super) fn tools_of(asked: &Asked) -> Arc<[Tool]> {
    let tries = asked.rules.running() == Running::Reads && asked.reads.is_some();
    asked
        .tools
        .iter()
        .filter(|tool| match tool.name() {
            "describe_table" | "find_tables" | "facts" => true,
            name => name == RUN_QUERY.name && tries,
        })
        .cloned() // shares its definition
        .chain(
            asked
                .reads
                .as_ref()
                // Its name and words are ours: it can't be refused.
                .and_then(|_| {
                    Tool::new(TIME_SPAN.name, TIME_SPAN.description, TIME_SPAN.arguments).ok()
                }),
        )
        .collect()
}

/// What the model is sent, and what its answer is read against.
pub(super) struct Sent {
    request: String,
    /// The values it may use by name.
    known: Vec<Known>,
    /// What the person settled about how it was read.
    settled: Vec<ask::Part>,
    /// It may yet be no question about the data.
    first: bool,
}

impl Sent {
    fn values(&self) -> Vec<&str> {
        self.known.iter().map(|known| &*known.value).collect()
    }
}

/// The newest question as the model is sent it, with what has been
/// settled about it so far.
fn to_send(session: &Session, asking: &Asking, first: bool) -> Sent {
    let ground = session.grounds.ground(&session.catalog);
    let mut known = session.known.to_vec(); // the question adds its own
    for value in asking.reading.known() {
        if !known.iter().any(|had| {
            had.table == value.table && had.column == value.column && had.value == value.value
        }) {
            known.push(value);
        }
    }
    let values: Vec<&str> = known.iter().map(|known| &*known.value).collect();
    // A value the question names may stand in the query it is about.
    let before = ask::named(&session.earlier, &values);
    let changed = !asking.settled.is_empty() || !asking.without.is_empty();
    let request = ask::understand_request(
        &ask::Asks {
            question: &session.question,
            engine: &session.engine,
            earlier: &before,
            known: &known,
            saved: &session.saved,
            reading: changed.then_some(&asking.reading),
            settled: &asking.settled,
            without: &asking.without,
        },
        &ground,
    );
    Sent {
        request,
        known,
        settled: asking.settled.clone(), // the task's own: the turn may change
        first,
    }
}

/// Goes on once the person has settled something: as [`write`].
pub(in crate::shell::assistant::ask) async fn go_on(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> State {
    write(this, session, false, cx).await.unwrap_or(State::Done)
}

/// Has the model read the newest question and write its query. Ends
/// waiting for Run, for the person to say which reading is meant, with an
/// answer in words, or with ways on. `None` when it isn't a question
/// about what the data holds, which only the `first` reading may find.
pub(super) async fn write(
    this: &WeakEntity<Assistant>,
    session: &Session,
    first: bool,
    cx: &mut AsyncApp,
) -> Option<State> {
    let sent = this
        .update(cx, |assistant, _| {
            Some(to_send(session, assistant.asking_mut()?, first))
        })
        .ok()
        .flatten();
    let Some(sent) = sent.map(Arc::new) else {
        return Some(State::Stopped("Closed".into()));
    };
    tier::start(this, session, &sent, cx).await;
    let came = work(this, session, &sent, cx).await;
    let unsure = if session.higher.is_some() {
        tier::unlike(this, session, &Try::of(&came), cx).await
    } else {
        None
    };
    if let Some(why) = unsure
        && let Some(stronger) = tier::raise(this, session, why, cx).await
    {
        return Box::pin(write(this, &stronger, first, cx)).await;
    }
    match came {
        Ok(Came::Query(written)) => accept(this, *written, cx),
        Ok(Came::Asks(reading)) => {
            this.update(cx, |assistant, cx| {
                if let Some(asking) = assistant.asking_mut() {
                    asking.reading = reading;
                    asking.phase = Phase::Choosing;
                }
                cx.notify();
            })
            .ok();
        }
        Ok(Came::Words(words)) => {
            this.update(cx, |assistant, cx| {
                if let Some(asking) = assistant.asking_mut() {
                    words.clone_into(&mut asking.summary);
                    asking.phase = Phase::Done;
                }
                assistant.answered(&words);
                cx.notify();
            })
            .ok();
        }
        Ok(Came::Elsewhere) => {
            super::drop_asking(this, cx);
            return None;
        }
        Ok(Came::Nothing(reading, nothing)) => {
            this.update(cx, |assistant, _| {
                if let Some(asking) = assistant.asking_mut() {
                    asking.reading = reading;
                }
            })
            .ok();
            nothing::say(this, nothing, cx);
        }
        Err(Ended::Stopped(state)) => {
            if first {
                super::drop_asking(this, cx);
            }
            return Some(state);
        }
        Err(Ended::GaveUp(tried)) => gave_up(this, tried, cx),
    }
    if let Some(why) = unsure {
        tier::unsure(this, session, why, cx);
    }
    Some(State::Done)
}

/// Rows code doubts go back to the model, which looks into it: the rows
/// of the query it answers with instead, or `None` where it stands by the
/// one it wrote, or nothing better came. Only where rows may be sent, as
/// what is doubted says something of them.
pub(super) async fn look_again(
    this: &WeakEntity<Assistant>,
    session: &Session,
    ran: &Ran,
    cx: &mut AsyncApp,
) -> Option<Ran> {
    let doubts = ask::doubts(&ran.listed.columns, &ran.listed.rows, &ran.shape);
    if doubts.is_empty() || ran.more || sent_now(this, session, cx) == 0 {
        return None;
    }
    let said = format!("Looked again: {}", doubts.join("; "));
    let better = rewritten(this, session, said, cx, |request, before| {
        ask::again_request(request, before, &doubts)
    })
    .await?;
    let why = "run without asking, as set, after looking again";
    let (rows, ms) = run_now(this, session, better, why, cx).await?;
    Some(Ran::read(rows, super::made(this, session, cx), ms))
}

/// What came of a query that was found not to answer its question.
pub(super) enum PutRight {
    /// Another is written: it waits for the person's Run.
    Waits,
    /// Another was run, as reads run without asking here.
    Ran(sequelizer_engine::result::Rows, u64),
    /// Nothing better came.
    Stands,
}

/// Writes the query again, once, as its rows don't answer the question.
pub(super) async fn put_right(
    this: &WeakEntity<Assistant>,
    session: &Session,
    said: String,
    cx: &mut AsyncApp,
    request: impl FnOnce(&str, &str) -> String,
) -> PutRight {
    let better = rewritten(this, session, said, cx, request).await;
    let Some(better) = better else {
        return PutRight::Stands;
    };
    let unasked = this
        .read_with(cx, |assistant, _| {
            let now = assistant.rules.as_ref();
            now.is_some_and(|rules| rules.running() == Running::Reads)
        })
        .unwrap_or(false);
    if !unasked {
        accept(this, better, cx);
        this.update(cx, |assistant, _| {
            if let Some(asking) = assistant.asking_mut() {
                asking.ran = None;
            }
        })
        .ok();
        return PutRight::Waits;
    }
    let why = "run without asking, as set, after putting it right";
    match run_now(this, session, better, why, cx).await {
        Some((rows, ms)) => PutRight::Ran(rows, ms),
        None => PutRight::Stands,
    }
}

/// Another query for the newest question, asked for with `request` made
/// of what it was sent and the query before; `None` where it is the same
/// one, or none came.
async fn rewritten(
    this: &WeakEntity<Assistant>,
    session: &Session,
    said: String,
    cx: &mut AsyncApp,
    request: impl FnOnce(&str, &str) -> String,
) -> Option<Written> {
    let (sent, before) = this
        .update(cx, |assistant, _| {
            let asking = assistant.asking_mut()?;
            asking.trail.push(Step::done(said, 0));
            asking.looked = Looked::Again;
            let sent = to_send(session, asking, false);
            // By the names this request gives its values.
            let before = ask::named(asking.sql.as_deref()?, &sent.values());
            Some((sent, before))
        })
        .ok()
        .flatten()?;
    let sent = Sent {
        request: request(&sent.request, &before),
        ..sent
    };
    let came = work(this, session, &sent, cx).await.ok();
    set_phase(this, Phase::Running, "Running…", cx);
    match came? {
        Came::Query(better) => {
            let named = ask::named(&better.sql, &sent.values());
            (!ask::same_query(&named, &before)).then_some(*better)
        }
        _ => None,
    }
}

/// Runs `better` in the place of the query before it, which stays where
/// this one fails.
async fn run_now(
    this: &WeakEntity<Assistant>,
    session: &Session,
    better: Written,
    why: &str,
    cx: &mut AsyncApp,
) -> Option<(sequelizer_engine::result::Rows, u64)> {
    let started = Instant::now();
    let asked = (&*better.sql, super::SHOWN_ROWS, why);
    let rows = read_for(this, session, asked, cx).await.ok()?;
    let ms = millis(started);
    accept(this, better, cx);
    set_phase(this, Phase::Running, "Running…", cx);
    Some((rows, ms))
}

/// The steps from what is sent to an answer that holds.
async fn work(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Sent,
    cx: &mut AsyncApp,
) -> Result<Came, Ended> {
    // Another handle on them: dropped for a model that takes none.
    let mut tools = Arc::clone(&session.tools);
    let mut conversation = asking(&sent.request);
    let mut so_far = SoFar::default();
    for step in 1..=STEPS {
        if step > 1
            && let Some(state) = limit_reached(this, session.rules.budget, cx)
        {
            return so_far.end(|_| Ended::Stopped(state));
        }
        let (phase, doing) = if step == 1 {
            (Phase::Reading, "Reading your question…")
        } else {
            (Phase::Writing, "Writing the query…")
        };
        set_phase(this, phase, doing, cx);
        let started = Instant::now();
        let told = ai::Told::new(rules(&tools), Arc::clone(&tools)).with_effort(Effort::High);
        let (back, stepped) = one_step(this, session, told, conversation, Words::Unsaid, cx).await;
        let stepped = match stepped {
            Ok(stepped) => stepped,
            // Small local models may know no tools: they write without.
            Err(trouble) if step == 1 && !tools.is_empty() && about_tools(&trouble.said) => {
                tools = Arc::from([]);
                conversation = asking(&sent.request);
                continue;
            }
            Err(trouble) => {
                let settings = settings_for(&trouble, &session.model);
                return so_far.end(|_| Ended::Stopped(fail(trouble, settings)));
            }
        };
        conversation = back.unwrap_or_default();
        if !stepped.calls.is_empty() {
            let what = looked_at(&stepped.calls);
            record(this, &what, started, stepped.spend, cx);
            let mut answers = Vec::with_capacity(stepped.calls.len());
            for call in stepped.calls {
                let outcome = look(this, session, sent, &call, cx).await;
                answers.push((call, outcome));
            }
            conversation.answer(answers);
            if step + 1 == STEPS {
                conversation.ask(ask::LAST_LOOK);
            }
            so_far.looked = true;
            continue;
        }
        let what = match (so_far.tries, &so_far.doubted) {
            (0, None) => "Read your question and wrote the query",
            _ => "Wrote it again",
        };
        record(this, what, started, stepped.spend, cx);
        match draft(this, session, sent, &stepped.text, &mut so_far, cx).await {
            Ok(Came::Query(written)) => {
                let doubts = repeated(session, &written.sql);
                if doubts.is_empty() || so_far.doubted.is_some() {
                    return Ok(Came::Query(written));
                }
                conversation.ask(&ask::doubt_request(&doubts));
                note(this, "Checked the joins: a total may count rows twice", cx);
                so_far.doubted = Some(written);
            }
            Ok(Came::Words(_)) if so_far.looked && !so_far.worded && step < STEPS => {
                so_far.worded = true;
                conversation.ask(ask::WORDS_CHECK);
            }
            Ok(came) => return Ok(came),
            Err(refused) => {
                so_far.tries += 1;
                so_far.tried = refused.tried.or(so_far.tried);
                if so_far.tries == TRIES {
                    break;
                }
                // One that went wrong time after time tends to go on as it
                // was: the last starts clean, unless that forgets what it found.
                if so_far.tries + 1 == TRIES && !so_far.looked {
                    let (request, last) = (&sent.request, &refused.told);
                    conversation =
                        asking(&format!("{request}\n\nAn earlier try went wrong. {last}"));
                } else {
                    conversation.ask(&refused.told);
                }
            }
        }
    }
    so_far.end(Ended::GaveUp)
}

/// The rules sent with `tools`: what each lets it do is said only where
/// it has it.
fn rules(tools: &[Tool]) -> Arc<str> {
    let looks = if tools.is_empty() {
        ""
    } else {
        ask::LOOK_RULES
    };
    let tries = if tools.iter().any(|tool| tool.name() == RUN_QUERY.name) {
        ask::TRY_RULES
    } else {
        ""
    };
    let span = if tools.iter().any(|tool| tool.name() == TIME_SPAN.name) {
        ask::SPAN_RULES
    } else {
        ""
    };
    format!("{}{looks}{span}{tries}", ask::UNDERSTAND_RULES).into()
}

/// Whether a provider's failure is that the model takes no tools:
/// Ollama's "does not support tools", and others' "tool use is not
/// supported".
fn about_tools(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("tool") && said.contains("support")
}

/// The model's answer, held against what is here: what its lines name, its
/// values in the data, its query by the planner.
async fn draft(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Sent,
    answer: &str,
    so_far: &mut SoFar,
    cx: &mut AsyncApp,
) -> Result<Came, Refused> {
    let told = |told: String| Refused { told, tried: None };
    let read = {
        let ground = session.grounds.ground(&session.catalog);
        ask::read_answer(answer, &ground, &sent.known)
    };
    let (reading, note, title, look, asks_why, sql) = match read {
        Some(Answer::Query {
            reading,
            note,
            title,
            chart,
            why,
            sql,
        }) => {
            let look = chart.as_deref().and_then(Look::read);
            (reading, note, title, look, why, sql)
        }
        Some(Answer::Words(words)) => return Ok(Came::Words(words)),
        Some(Answer::Asks(reading)) => return Ok(Came::Asks(reading.settle(&sent.settled))),
        Some(Answer::Elsewhere) if sent.first => return Ok(Came::Elsewhere),
        Some(Answer::Elsewhere) | None => {
            return Err(told(
                "That can't be used: it needs a line for each thing you decided, then one \
                 read-only query in one ```sql block."
                    .to_owned(),
            ));
        }
    };
    let sql = without_home(session.dialect, &sql).into_owned();
    let reading = ask::with_named(reading, &sql, &sent.known).settle(&sent.settled);
    let (reading, sql) = match there(this, session, (reading, sql), &mut so_far.absent, cx).await {
        There::Yes(reading, sql) => (reading, sql),
        There::No(why) => return Err(told(why)),
        There::Nowhere(reading, nothing) => return Ok(Came::Nothing(reading, nothing)),
    };
    let values = sent.values();
    let (sql, written) = fill(sql, &values).map_err(|why| told(why.told(values.len())))?;
    set_phase(this, Phase::Checking, "Checking it…", cx);
    let started = Instant::now();
    match check(this, session, &sql, cx).await {
        Ok(reads) => {
            let said = reads.map_or_else(
                || "Checked the plan".to_owned(),
                |rows| {
                    let rows = units::count(rows, "row", "rows");
                    format!("Checked the plan: reads about {rows}")
                },
            );
            Ok(Came::Query(Box::new(Written {
                // As a follow-up is told it, by the reading's own names.
                named: ask::named(&sql, &reading.values()).into(),
                sql: sql.into(),
                reads,
                planned: Step::done(said, millis(started)),
                reading,
                note,
                title,
                look,
                asks_why,
                refused: so_far.tries,
            })))
        }
        Err(error) => {
            // The planner's words may quote a value: it goes back by name.
            let said = ask::redact(&error, &values);
            push(this, Step::refused(&*said, millis(started)), cx);
            Err(Refused {
                told: ask::fix_request(&written, &said),
                tried: Some(Tried {
                    sql: sql.into(),
                    said: error.into(),
                }),
            })
        }
    }
}

/// Whether the values a query holds its columns against are there.
enum There {
    /// Each as its column writes it.
    Yes(ask::Reading, String),
    /// One isn't: what the model is told, to look for it.
    No(String),
    /// Nor did it find another: that answers the question.
    Nowhere(ask::Reading, Nothing),
}

/// Looks for each value the model wrote itself, where the AI may read
/// here. One spelt another way is put as the column has it, on this Mac;
/// one that isn't there goes back once, as only the model knows what else
/// was meant.
async fn there(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (mut reading, mut sql): (ask::Reading, String),
    absent: &mut Vec<Box<str>>,
    cx: &mut AsyncApp,
) -> There {
    if !session.runs() {
        return There::Yes(reading, sql);
    }
    for at in 0..reading.parts.len() {
        let Some(part) = reading.parts.get_mut(at) else {
            continue;
        };
        let words = part.words.clone(); // beside the part, which may change
        let (Outcome::One(meaning) | Outcome::Assumed { meaning, .. }) = &mut part.outcome else {
            continue;
        };
        let Source::Value {
            table,
            column,
            value,
            how: how @ How::Proposed,
        } = &mut meaning.source
        else {
            continue;
        };
        let literal = format!("'{}'", value.replace('\'', "''"));
        if !ask::holds_against(&sql, column, value) {
            continue;
        }
        let looked = (&**value, &*words);
        match nothing::look(this, session, (table, column), looked, cx).await {
            nothing::Look::There(spelled) if spelled != *value => {
                // A query that folds case itself has it right already.
                if !sql.to_ascii_lowercase().contains("lower(") {
                    let right = format!("'{}'", spelled.replace('\'', "''"));
                    sql = sql.replace(&literal, &right);
                    meaning.chip = meaning.chip.replace(&**value, &spelled).into();
                    *value = spelled;
                    // Read from the data now: by name from here on.
                    *how = How::Spelled;
                }
            }
            nothing::Look::There(_) | nothing::Look::Unread => {}
            nothing::Look::Nowhere => {
                let known = format!("{table}.{column}={value}");
                let again = absent.iter().any(|a| **a == *known);
                if !again && sent_now(this, session, cx) > 0 {
                    absent.push(known.into());
                    let held = nothing::held(this, session, (table, column), cx).await;
                    let told = ask::absent_request(table, column, value, &held);
                    let said = format!("Nothing in {} has {column} “{value}”", table.table);
                    push(this, Step::refused(said, 0), cx);
                    return There::No(told);
                }
                if let Some(nothing) = nothing::no_value(this, session, (&reading, at), cx).await {
                    return There::Nowhere(reading, nothing);
                }
            }
        }
    }
    There::Yes(reading, sql)
}

/// `written` with its values filled in, and as it is kept: a value the
/// model wrote out itself (it may have seen it in rows) is named again.
fn fill(written: String, values: &[&str]) -> Result<(String, String), Unfilled> {
    match ask::fill(&written, values) {
        Err(Unfilled::Literal(_)) => {
            let named = ask::named(&written, values);
            Ok((ask::fill(&named, values)?, named))
        }
        filled => Ok((filled?, written)),
    }
}

/// Answers one look: the catalog's here, a query through the AI's session.
async fn look(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Sent,
    call: &Call,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    match call.name() {
        "facts" => {
            let (_, knowledge) = known(&session.rules.knowledge);
            sequelizer_context::facts_about(
                &knowledge,
                call.text("table").unwrap_or_default(),
                call.text("columns").unwrap_or_default(),
            )
        }
        name if name == RUN_QUERY.name => {
            let sql = call.text("sql").ok_or("Give the query as `sql`.")?;
            try_out(this, session, sent, sql, cx).await
        }
        name if name == TIME_SPAN.name => {
            if sent_now(this, session, cx) == 0 {
                return Err("That can't be read here. Answer from the tables.".to_owned());
            }
            let started = Instant::now();
            let table = call.text("table").unwrap_or_default();
            let (said, told) = nothing::spans(this, session, table, cx).await?;
            push(this, Step::done(said, millis(started)), cx);
            Ok(told)
        }
        name => look_up(&session.catalog, call).map_or_else(
            || Err(format!("There is no tool called {name}.")),
            |(_, outcome)| outcome,
        ),
    }
}

/// Runs a query the model tries on its way, as things are set now: the
/// person may have changed them since it started.
async fn try_out(
    this: &WeakEntity<Assistant>,
    session: &Session,
    sent: &Sent,
    sql: &str,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    let most = sent_now(this, session, cx);
    let still = this
        .read_with(cx, |assistant, _| {
            let now = assistant.rules.as_ref();
            now.is_some_and(|rules| rules.running() == Running::Reads)
        })
        .unwrap_or(false);
    let offered = session.tools.iter().any(|t| t.name() == RUN_QUERY.name);
    if !offered || !still || most == 0 {
        return Err("Queries can't be tried here. Answer from the tables.".to_owned());
    }
    let values = sent.values();
    let sql = without_home(session.dialect, sql);
    let (sql, _) = fill(sql.into_owned(), &values).map_err(|why| why.told(values.len()))?;
    set_phase(this, Phase::Writing, "Trying a query…", cx);
    let started = Instant::now();
    let most = u32::try_from(most).unwrap_or(u32::MAX);
    let asked = (&*sql, most, "tried while writing the query");
    match read_for(this, session, asked, cx).await {
        Ok(rows) => {
            let said = format!("Tried a query: {}", rows_said(rows.rows.len(), rows.more));
            push(this, Step::done(said, millis(started)), cx);
            Ok(sequelizer_context::result_text(
                &rows.columns,
                &rows.rows,
                rows.more,
                &rows.withheld,
            ))
        }
        Err(error) => {
            let said = ask::redact(&error, &values);
            push(this, Step::refused(&*said, millis(started)), cx);
            Err(said)
        }
    }
}

/// The totals of `sql` a join counts more than once, each said.
fn repeated(session: &Session, sql: &str) -> Vec<String> {
    let home = [session.dialect.home_schema()];
    repeats(
        session.dialect,
        sql,
        &session.catalog,
        &session.grounds.facts,
        &home,
    )
    .iter()
    .map(|repeat| {
        format!(
            "{} counts a row of {} once for every row of {} joined to it",
            repeat.figure, repeat.table, repeat.by
        )
    })
    .collect()
}

/// What a step's calls look at, in a line.
fn looked_at(calls: &[Call]) -> String {
    let mut places: Vec<&str> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for call in calls {
        if let Some(table) = call.text("table")
            && !places.contains(&table)
        {
            places.push(table);
        }
        if let Some(said) = call.text("words") {
            words.push(format!("“{said}”"));
        }
    }
    match (places.is_empty(), words.is_empty()) {
        (true, true) => "Wrote a query to try".to_owned(),
        (true, false) => format!("Looked for {}", words.join(" and ")),
        (false, true) => format!("Looked at {}", places.join(" and ")),
        (false, false) => format!(
            "Looked at {} and for {}",
            places.join(", "),
            words.join(" and ")
        ),
    }
}

/// The query holds: how the question was read for it is shown, and it
/// waits for Run.
fn accept(this: &WeakEntity<Assistant>, written: Written, cx: &mut AsyncApp) {
    this.update(cx, |assistant, _| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.extend(found(&written.reading));
            asking.reading = written.reading;
            asking.note = written.note;
            asking.look = written.look;
            asking.asks_why = written.asks_why.or(asking.asks_why);
            // Put right, it is still about the same thing.
            asking.title = written.title.or_else(|| asking.title.take());
        }
    })
    .ok();
    let planned = (written.planned, written.reads);
    ready(this, planned, (&written.sql, &written.named), cx);
}

fn note(this: &WeakEntity<Assistant>, said: &str, cx: &mut AsyncApp) {
    push(this, Step::done(said, 0), cx);
}

fn push(this: &WeakEntity<Assistant>, step: Step, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(step);
        }
        cx.notify();
    })
    .ok();
}

/// No query that works came of it: said, with the last one the server
/// refused for the person to put right.
fn gave_up(this: &WeakEntity<Assistant>, tried: Option<Tried>, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.phase = Phase::Failed;
            // Kept with the thread and told to the model: no value in it.
            asking.why = Some(GAVE_UP.into());
            asking.tried = tried;
        }
        cx.notify();
    })
    .ok();
}
