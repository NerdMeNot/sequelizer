//! Writing the query, as an analyst would: from the settled reading, with
//! the catalog to look in and, where reads run without asking, queries of
//! its own to try. A query the server refuses goes back with its words;
//! one whose totals a join repeats, or whose rows look wrong, goes back
//! once with what code noticed.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::{Call, Tool};
use sequelizer_context::RUN_QUERY;
use sequelizer_context::ask::{self, Meaning, Unfilled};
use sequelizer_engine::Running;
use sequelizer_sql::repeats;

use super::{
    asking, check, found, millis, one_step, read_for, ready, record, rows_said, sent_now,
    set_phase, to_write,
};
use crate::shell::assistant::ask::{GAVE_UP, Phase, Ran, Session, Step, Tried};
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
    /// As the model wrote it, values as `:v1`.
    named: Box<str>,
    reads: Option<u64>,
    planned: Step,
    /// The guesses it put right on the way.
    better: Vec<(usize, Meaning)>,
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
    tried: Option<Tried>,
    /// It works, but code doubted it: used if nothing better comes.
    doubted: Option<Written>,
}

impl SoFar {
    fn end(self, why: impl FnOnce(Option<Tried>) -> Ended) -> Result<Written, Ended> {
        let tried = self.tried;
        self.doubted.ok_or_else(|| why(tried))
    }
}

/// The tools a query is written with: the catalog's, and queries of its
/// own only where they run without asking and rows may be sent, as each
/// would otherwise wait for the person.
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
        .collect()
}

/// Writes the query from the settled reading. Ends waiting for Run, or
/// with ways on.
pub(in crate::shell::assistant::ask) async fn write(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> State {
    let request = this
        .update(cx, |assistant, _| {
            let asking = assistant.asking_mut()?;
            asking.trail.extend(found(&asking.reading));
            Some(to_write(session, &asking.reading))
        })
        .ok()
        .flatten();
    let Some(request) = request else {
        return State::Stopped("Closed".into());
    };
    match work(this, session, &request, cx).await {
        Ok(written) => {
            correct(this, written.better, cx);
            let planned = (written.planned, written.reads);
            ready(this, planned, (&written.sql, &written.named), cx);
            State::Done
        }
        Err(Ended::Stopped(state)) => state,
        Err(Ended::GaveUp(tried)) => {
            gave_up(this, tried, cx);
            State::Done
        }
    }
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
    let (request, before) = this
        .update(cx, |assistant, _| {
            let asking = assistant.asking_mut()?;
            // The step's own copy: the answer goes on being drawn.
            let before = asking.written.clone()?;
            let said = format!("Looked again: {}", doubts.join("; "));
            asking.trail.push(Step::done(said, 0));
            Some((to_write(session, &asking.reading), before))
        })
        .ok()
        .flatten()?;
    let request = ask::again_request(&request, &before, &doubts);
    let better = work(this, session, &request, cx).await.ok();
    set_phase(this, Phase::Running, "Running…", cx);
    let better = better.filter(|better| !ask::same_query(&better.named, &before))?;
    let started = Instant::now();
    let why = "run without asking, as set, after looking again";
    let asked = (&*better.sql, super::SHOWN_ROWS, why);
    let rows = read_for(this, session, asked, cx).await.ok()?;
    let ran = Ran::read(rows, millis(started));
    correct(this, better.better, cx);
    let planned = (better.planned, better.reads);
    ready(this, planned, (&better.sql, &better.named), cx);
    set_phase(this, Phase::Running, "Running…", cx);
    Some(ran)
}

/// The steps from `request` to a query that passed the planner.
async fn work(
    this: &WeakEntity<Assistant>,
    session: &Session,
    request: &str,
    cx: &mut AsyncApp,
) -> Result<Written, Ended> {
    // Another handle on them: dropped for a model that takes none.
    let mut tools = Arc::clone(&session.tools);
    let mut conversation = asking(request);
    let mut so_far = SoFar::default();
    for step in 1..=STEPS {
        if step > 1
            && let Some(state) = limit_reached(this, session.rules.budget, cx)
        {
            return so_far.end(|_| Ended::Stopped(state));
        }
        set_phase(this, Phase::Writing, "Writing the query…", cx);
        let started = Instant::now();
        let told = (rules(&tools), Arc::clone(&tools));
        let (back, stepped) = one_step(this, session, told, conversation, Words::Unsaid, cx).await;
        let stepped = match stepped {
            Ok(stepped) => stepped,
            // Small local models may know no tools: they write without.
            Err(trouble) if step == 1 && !tools.is_empty() && about_tools(&trouble.said) => {
                tools = Arc::from([]);
                conversation = asking(request);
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
            record(this, session, &what, started, stepped.spend, cx).await;
            let mut answers = Vec::with_capacity(stepped.calls.len());
            for call in stepped.calls {
                let outcome = look(this, session, &call, cx).await;
                answers.push((call, outcome));
            }
            conversation.answer(answers);
            if step + 1 == STEPS {
                conversation.ask(ask::LAST_LOOK);
            }
            so_far.looked = true;
            continue;
        }
        let what = if so_far.tries == 0 && so_far.doubted.is_none() {
            "Wrote the query"
        } else {
            "Wrote it again"
        };
        record(this, session, what, started, stepped.spend, cx).await;
        match draft(this, session, &stepped.text, cx).await {
            Ok(written) => {
                let doubts = repeated(session, &written.sql);
                if doubts.is_empty() || so_far.doubted.is_some() {
                    return Ok(written.after(so_far.doubted));
                }
                conversation.ask(&ask::doubt_request(&doubts));
                note(this, "Checked the joins: a total may count rows twice", cx);
                so_far.doubted = Some(written);
            }
            Err(refused) => {
                so_far.tries += 1;
                so_far.tried = refused.tried.or(so_far.tried);
                if so_far.tries == TRIES {
                    break;
                }
                // One that went wrong time after time tends to go on as it
                // was: the last starts clean, unless that forgets what it found.
                if so_far.tries + 1 == TRIES && !so_far.looked {
                    let last = &refused.told;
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

impl Written {
    /// This one, written after `doubted`: what that one put right holds
    /// where this one says nothing of it.
    fn after(self, doubted: Option<Self>) -> Self {
        let better = if self.better.is_empty() {
            doubted.map_or_else(Vec::new, |doubted| doubted.better)
        } else {
            self.better
        };
        Self { better, ..self }
    }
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
    format!("{}{looks}{tries}", ask::WRITE_RULES).into()
}

/// Whether a provider's failure is that the model takes no tools:
/// Ollama's "does not support tools", and others' "tool use is not
/// supported".
fn about_tools(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("tool") && said.contains("support")
}

/// The model's answer as a query: its values filled in, checked by the
/// planner.
async fn draft(
    this: &WeakEntity<Assistant>,
    session: &Session,
    answer: &str,
    cx: &mut AsyncApp,
) -> Result<Written, Refused> {
    let told = |told: String| Refused { told, tried: None };
    let written = ask::sql_of(answer).ok_or_else(|| {
        told(
            "That isn't one read-only query. Answer with the query alone, in one ```sql block."
                .to_owned(),
        )
    })?;
    let (values, better) = this
        .read_with(cx, |assistant, _| {
            let reading = &assistant.turns.last()?.ask.as_ref()?.reading;
            let ground = session.grounds.ground(&session.catalog);
            Some((
                values_of(reading),
                ask::corrections(answer, reading, &ground),
            ))
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    let values: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
    let (sql, written) = fill(written, &values).map_err(|why| told(why.told(values.len())))?;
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
            Ok(Written {
                sql: sql.into(),
                named: written.into(),
                reads,
                planned: Step::done(said, millis(started)),
                better,
            })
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

/// The reading's values, to be filled in after the model answers.
fn values_of(reading: &ask::Reading) -> Vec<Box<str>> {
    reading.values().into_iter().map(Box::from).collect()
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
            try_out(this, session, sql, cx).await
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
    let values = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            Some(values_of(&asking.reading))
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    let values: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
    let (sql, _) = fill(sql.to_owned(), &values).map_err(|why| why.told(values.len()))?;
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
    repeats(session.dialect, sql, &session.catalog, &home)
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

/// The guesses the model put right: each chip says what the query uses.
fn correct(this: &WeakEntity<Assistant>, better: Vec<(usize, Meaning)>, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            for (part, meaning) in better {
                let said = format!("Found better: {}", meaning.chip);
                asking.trail.push(Step::done(said, 0));
                asking.reading.correct(part, meaning);
            }
        }
        cx.notify();
    })
    .ok();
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
