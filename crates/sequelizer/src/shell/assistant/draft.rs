//! A table's knowledge drafted by the AI, when the person asks for it on
//! the Knowledge tab: from the catalog alone, or with sample rows read on
//! this window's environment (through the AI's read-only connection, its
//! personal columns withheld or redacted as AI privacy says, the read
//! audited). The draft waits as a proposal: nothing is kept until the
//! person keeps it.

use std::sync::Arc;

use gpui::{AsyncApp, Context, WeakEntity};
use sequelizer_ai::{Conversation, Spend, Tool, Trouble};
use sequelizer_context::facts::{self, Facts};
use sequelizer_context::knowledge::{self, DraftFrom};
use sequelizer_context::{Name, Table};
use sequelizer_engine::{AiAccess, Personal};
use sequelizer_pg::Limits;
use sequelizer_store::{Actor, Audit, Scope};

use super::{Assistant, Place, Rules, read_rules, record_spend};
use crate::ai::{self, Key};
use crate::io::Io;
use crate::local::Local;

/// Rows a draft reads, at most: enough to see codes and units.
const SAMPLE_ROWS: u16 = 20;

/// What the person asked to draft.
pub struct DraftAsk {
    pub table: Table,
    /// Today's text, which the draft builds on.
    pub current: Option<Box<str>>,
    /// Read sample rows on this environment; else the catalog alone.
    pub values: bool,
    /// What the person said to work in, when they told the AI something.
    pub note: Option<Box<str>>,
    /// Say what every column holds (Meaning), with how the person's own
    /// queries read the table, a line each; `None` drafts only what isn't
    /// plain, for a person to keep.
    pub whole_table: Option<Box<str>>,
}

/// What came back of a draft, and what it cost.
pub struct Described {
    pub facts: Facts,
    pub tokens: u64,
    /// Columns whose values were withheld as personal.
    pub withheld: usize,
}

/// The most a description may write: about 200 columns.
const WRITTEN: u64 = 8_000;
/// The most a draft of the unclear columns may write.
const DRAFTED: u64 = 1_500;

/// The drafted facts as the store keeps them, or why there are none.
pub type Drafted = Result<Box<str>, Trouble>;

impl Assistant {
    /// Drafts `ask`'s table's text and hands it to `done` on the UI
    /// thread.
    pub fn draft_knowledge(
        &self,
        ask: DraftAsk,
        done: impl FnOnce(Drafted, &mut gpui::App) + 'static,
        cx: &Context<Self>,
    ) {
        // The task's own copy: it outlives this borrow of the panel.
        let place = self.place.clone();
        let rules = place
            .as_ref()
            .map(|place| read_rules(place, Arc::clone(&self.whole), cx));
        // Detached on purpose: it holds the assistant weakly and ends by
        // itself; a closed window drops its answer.
        cx.spawn(async move |this, cx| {
            let drafted = match (place, rules) {
                (Some(place), Some(rules)) => draft(&this, &place, ask, rules.await, cx)
                    .await
                    .map(|described| described.facts.to_yaml().into()),
                _ => Err(refused(
                    "Not connected yet",
                    "Try again once the connection is open.",
                )),
            };
            cx.update(|cx| done(drafted, cx));
        })
        .detach();
    }
}

/// Writes what `ask`'s table holds, for Meaning, which keeps it itself.
pub async fn describe(
    this: &WeakEntity<Assistant>,
    ask: DraftAsk,
    cx: &mut AsyncApp,
) -> Result<Described, Trouble> {
    let (place, rules) = where_and_how(this, cx)?;
    draft(this, &place, ask, rules.await, cx).await
}

/// Runs one check of Meaning's as [`Assistant::probe`] does.
pub async fn check(this: &WeakEntity<Assistant>, sql: &str, cx: &mut AsyncApp) -> Probed {
    let (place, rules) = where_and_how(this, cx)?;
    probe(this, &place, sql, rules.await, cx).await
}

/// Asks the model `question` about what `preamble` tells it, for its
/// words and the tokens they took. Nothing is read from the database.
pub async fn write(
    this: &WeakEntity<Assistant>,
    preamble: String,
    question: &str,
    cx: &AsyncApp,
) -> Result<(String, u64), Trouble> {
    let (_, rules) = where_and_how(this, cx)?;
    let (rules, model, vendor) = allowed(rules.await, false)?;
    written(&rules, (model, vendor), (preamble, question), WRITTEN, cx).await
}

/// Where the window is connected, and the rules as they are kept now.
fn where_and_how(
    this: &WeakEntity<Assistant>,
    cx: &AsyncApp,
) -> Result<(Place, impl Future<Output = Option<Rules>> + use<>), Trouble> {
    this.read_with(cx, |assistant, cx| {
        // The task's own copy: it outlives this borrow of the panel.
        let place = assistant.place.clone()?;
        let rules = read_rules(&place, Arc::clone(&assistant.whole), cx);
        Some((place, rules))
    })
    .ok()
    .flatten()
    .ok_or_else(|| {
        refused(
            "Not connected yet",
            "Try again once the connection is open.",
        )
    })
}

/// A check's rows, or why there are none.
pub type Probed = Result<Vec<Box<[Option<Box<str>>]>>, Trouble>;

/// Rows a check reads at most: its statements group and count.
const PROBE_ROWS: u32 = 100;

impl Assistant {
    /// Runs one of the Atlas's checks (`sequelizer_pg::atlas::probe_sql`)
    /// through the AI's read-only session, audited, and hands its rows
    /// to `done`. Nothing of it goes to a model.
    pub fn probe(
        &self,
        sql: String,
        done: impl FnOnce(Probed, &mut gpui::App) + 'static,
        cx: &Context<Self>,
    ) {
        // The task's own copy: it outlives this borrow of the panel.
        let place = self.place.clone();
        let rules = place
            .as_ref()
            .map(|place| read_rules(place, Arc::clone(&self.whole), cx));
        // Detached on purpose: it holds the assistant weakly and ends by
        // itself; a closed window drops its answer.
        cx.spawn(async move |this, cx| {
            let probed = match (place, rules) {
                (Some(place), Some(rules)) => probe(&this, &place, &sql, rules.await, cx).await,
                _ => Err(refused(
                    "Not connected yet",
                    "Try again once the connection is open.",
                )),
            };
            cx.update(|cx| done(probed, cx));
        })
        .detach();
    }
}

async fn probe(
    this: &WeakEntity<Assistant>,
    place: &Place,
    sql: &str,
    rules: Option<Rules>,
    cx: &mut AsyncApp,
) -> Probed {
    let rules = rules.ok_or_else(|| {
        refused(
            "Sequelizer's own file couldn't be read",
            "Try again. If it keeps failing, quit and reopen Sequelizer.",
        )
    })?;
    if rules.access == AiAccess::SuggestOnly {
        return Err(refused(
            "The AI may not read rows on this connection",
            "Let it read in Settings › AI access to check facts against the data.",
        ));
    }
    super::open_reader(this, cx)
        .await
        .map_err(|why| refused("Couldn't check", &why))?;
    let personal = super::withheld(this, rules.privacy.personal, cx)
        .await
        .map_err(|why| refused("Couldn't check", &why))?;
    let reading = this
        .update(cx, |assistant, _| {
            assistant.reader.as_ref().map(|reader| {
                reader.read(
                    sql,
                    (rules.access, &rules.scope),
                    Limits::default().with_rows(PROBE_ROWS),
                    personal,
                )
            })
        })
        .ok()
        .flatten()
        .ok_or_else(|| refused("Couldn't check", "The window closed."))?;
    let read = reading.await;
    let outcome: Box<str> = match &read {
        Ok(read) => format!("ok, {} rows, an Atlas check", read.rows.len()).into(),
        Err(error) => format!("refused or failed: {error}").into(),
    };
    audit(place, sql, outcome, cx).await;
    read.map(|read| read.rows)
        .map_err(|error| refused("Couldn't check", &error.to_string()))
}

fn refused(said: &str, fix: &str) -> Trouble {
    Trouble::new(said, fix)
}

/// Checks the rules allow it: a model, room under the month's limit,
/// and (for values) reads and sample rows allowed here.
fn allowed(rules: Option<Rules>, values: bool) -> Result<(Rules, Box<str>, &'static str), Trouble> {
    let rules = rules.ok_or_else(|| {
        refused(
            "Sequelizer's own file couldn't be read",
            "Try again. If it keeps failing, quit and reopen Sequelizer.",
        )
    })?;
    let model = rules.model.clone().ok_or_else(|| {
        refused(
            "No model drafts yet",
            "Set up a provider and pick a model for answers in Settings › AI.",
        )
    })?;
    if let Some(over) = rules.budget.filter(|budget| budget.reached(0.)) {
        return Err(refused(
            &format!("This month's limit of ${:.2} is reached", over.limit),
            "Raise or remove the limit in Settings › AI.",
        ));
    }
    if values && rules.access == AiAccess::SuggestOnly {
        return Err(refused(
            "The AI may not read rows on this connection",
            "Draft from the catalog alone, or let it read in Settings › AI access.",
        ));
    }
    if values && rules.privacy.sample_rows == 0 {
        return Err(refused(
            "This connection sends no data values to the AI",
            "Draft from the catalog alone, or allow sample rows in Settings › AI privacy.",
        ));
    }
    let vendor = ai::vendor_of(&model)
        .ok_or_else(|| refused("Unknown provider", "Pick another model in Settings › AI."))?;
    Ok((rules, model, vendor))
}

/// `"schema"."table"`, quoted for any name.
fn quoted(name: &Name) -> String {
    let quote = |part: &str| format!("\"{}\"", part.replace('"', "\"\""));
    format!("{}.{}", quote(&name.schema), quote(&name.table))
}

async fn draft(
    this: &WeakEntity<Assistant>,
    place: &Place,
    ask: DraftAsk,
    rules: Option<Rules>,
    cx: &mut AsyncApp,
) -> Result<Described, Trouble> {
    let (rules, model, vendor) = allowed(rules, ask.values)?;
    if !rules
        .scope
        .allows(&ask.table.name.schema, &ask.table.name.table)
    {
        return Err(refused(
            "This table is outside what the AI may read here",
            "Settings › AI access sets what it may read on this connection.",
        ));
    }
    let samples = if ask.values {
        // Describing a table never needs what is about a person.
        let personal = if ask.whole_table.is_some() {
            rules.privacy.personal.min(Personal::Redacted)
        } else {
            rules.privacy.personal
        };
        Some(samples(this, place, (&rules, personal), &ask.table.name, cx).await?)
    } else {
        None
    };
    let preamble = knowledge::draft_preamble(&DraftFrom {
        table: &ask.table,
        current: ask.current.as_deref(),
        samples: samples.as_ref().map(|(text, _)| &**text),
        environment: place.environment.as_ref().map(|e| &*e.name),
        note: ask.note.as_deref(),
        every_column: ask.whole_table.is_some(),
        queries: ask.whole_table.as_deref().filter(|q| !q.is_empty()),
    });
    let question = format!(
        "Write the facts about {} now, as YAML in the shape given, and nothing else.",
        ask.table.name
    );
    let most = if ask.whole_table.is_some() || ask.note.is_some() {
        WRITTEN
    } else {
        DRAFTED
    };
    let (text, tokens) = written(&rules, (model, vendor), (preamble, &question), most, cx).await?;
    let read = facts::read_draft(&text).map_err(|error| {
        refused(
            "The model's facts couldn't be read",
            &format!("{error}. Try again, or pick another model in Settings › AI."),
        )
    })?;
    // Facts about columns the table doesn't have are dropped.
    let (mut fitted, _) = read.fitted(&ask.table);
    // Unless a person's words may have said it.
    if ask.note.is_none() {
        fitted.without_keys_personal(&ask.table);
    }
    // Only a person says that a column was renamed.
    for column in &mut fitted.columns {
        column.also.clear();
    }
    if fitted.is_empty() {
        return Err(refused(
            "The model found nothing to say",
            "Try again with sample rows, or fill the fields in yourself.",
        ));
    }
    Ok(Described {
        facts: fitted,
        tokens,
        withheld: samples.map_or(0, |(_, withheld)| withheld),
    })
}

/// What the model writes when asked `question` after `preamble`, without
/// a code fence, and the tokens it took; its spend is recorded.
async fn written(
    rules: &Rules,
    (model, vendor): (Box<str>, &'static str),
    (preamble, question): (String, &str),
    most: u64,
    cx: &AsyncApp,
) -> Result<(String, u64), Trouble> {
    let connecting = cx.update(|cx| {
        ai::connect(
            cx.global::<Io>(),
            &model,
            Key::from_kept(rules.key),
            rules.address.clone(),
        )
    });
    let gateway = connecting.await?;
    let mut conversation = Conversation::new();
    conversation.ask(question);
    let tools: Arc<[Tool]> = Arc::from(Vec::new());
    let stepping = cx.update(|cx| {
        ai::step_within(
            cx.global::<Io>(),
            &gateway,
            vendor,
            conversation,
            (preamble.into(), tools),
            None,
            most,
        )
    });
    let (_, stepped) = stepping.await;
    let stepped = match stepped {
        Ok(stepped) => stepped,
        Err(trouble) => {
            record_spend(model, Spend::default(), cx).await;
            return Err(trouble);
        }
    };
    let tokens = stepped
        .spend
        .input_tokens
        .unwrap_or_default()
        .saturating_add(stepped.spend.output_tokens.unwrap_or_default());
    record_spend(model, stepped.spend, cx).await;
    let text = knowledge::unfenced(&stepped.text);
    if text.is_empty() {
        return Err(refused(
            "The model sent back nothing",
            "Try again, or pick another model in Settings › AI.",
        ));
    }
    Ok((text.to_owned(), tokens))
}

/// Up to [`SAMPLE_ROWS`] rows of `name`, read as the AI and audited, and
/// how many of its columns were withheld.
async fn samples(
    this: &WeakEntity<Assistant>,
    place: &Place,
    (rules, personal): (&Rules, Personal),
    name: &Name,
    cx: &mut AsyncApp,
) -> Result<(String, usize), Trouble> {
    super::open_reader(this, cx)
        .await
        .map_err(|why| refused("Couldn't read sample rows", &why))?;
    let personal = super::withheld(this, personal, cx)
        .await
        .map_err(|why| refused("Couldn't read sample rows", &why))?;
    let rows = rules.privacy.sample_rows.min(SAMPLE_ROWS);
    let sql = format!("SELECT * FROM {} LIMIT {rows}", quoted(name));
    let reading = this
        .update(cx, |assistant, _| {
            assistant.reader.as_ref().map(|reader| {
                reader.read(
                    &sql,
                    (rules.access, &rules.scope),
                    Limits::default().with_rows(u32::from(rows)),
                    personal,
                )
            })
        })
        .ok()
        .flatten()
        .ok_or_else(|| refused("Couldn't read sample rows", "The window closed."))?;
    let read = reading.await;
    let outcome: Box<str> = match &read {
        Ok(read) => format!("ok, {} rows, for a knowledge draft", read.rows.len()).into(),
        Err(error) => format!("refused or failed: {error}").into(),
    };
    audit(place, &sql, outcome, cx).await;
    let read = read.map_err(|error| refused("Couldn't read sample rows", &error.to_string()))?;
    let text =
        sequelizer_context::result_text(&read.columns, &read.rows, read.more, &read.withheld);
    Ok((text, read.withheld.len()))
}

/// The read goes to the audit log, as every statement the AI runs does.
async fn audit(place: &Place, sql: &str, outcome: Box<str>, cx: &AsyncApp) {
    // Owned by the store's job.
    let (label, database, sql) = (
        place.label.clone(),
        place.database.clone(),
        Box::<str>::from(sql),
    );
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
                    question: Some("Draft this table's knowledge"),
                    approved_by: None,
                    outcome: &outcome,
                })
                .ok()
        })
    })
    .await;
}
