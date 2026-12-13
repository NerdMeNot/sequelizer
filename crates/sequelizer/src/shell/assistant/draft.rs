//! A table's knowledge drafted by the AI, when the person asks for it on
//! the Knowledge tab: from the catalog alone, or with sample rows read on
//! this window's environment (through the AI's read-only connection, its
//! personal columns withheld or redacted as AI privacy says, the read
//! audited). The draft waits as a proposal: nothing is kept until the
//! person keeps it.

use std::sync::Arc;

use gpui::{AsyncApp, Context, WeakEntity};
use sequelizer_ai::{Conversation, Spend, Tool, Trouble};
use sequelizer_context::facts;
use sequelizer_context::knowledge::{self, DraftFrom};
use sequelizer_context::{Name, Table};
use sequelizer_engine::AiAccess;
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
}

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
        let rules = place.as_ref().map(|place| read_rules(place, cx));
        // Detached on purpose: it holds the assistant weakly and ends by
        // itself; a closed window drops its answer.
        cx.spawn(async move |this, cx| {
            let drafted = match (place, rules) {
                (Some(place), Some(rules)) => draft(&this, &place, ask, rules.await, cx).await,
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
        let rules = place.as_ref().map(|place| read_rules(place, cx));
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
    let reading = this
        .update(cx, |assistant, _| {
            assistant.reader.as_ref().map(|reader| {
                reader.read(
                    sql,
                    (rules.access, &rules.scope),
                    Limits::default().with_rows(PROBE_ROWS),
                    rules.privacy.personal,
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
) -> Drafted {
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
        Some(samples(this, place, &rules, &ask.table.name, cx).await?)
    } else {
        None
    };
    let preamble: Arc<str> = knowledge::draft_preamble(&DraftFrom {
        table: &ask.table,
        current: ask.current.as_deref(),
        samples: samples.as_deref(),
        environment: place.environment.as_ref().map(|e| &*e.name),
        note: ask.note.as_deref(),
    })
    .into();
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
    conversation.ask(&format!(
        "Write the facts about {} now, as YAML in the shape given, and nothing else.",
        ask.table.name
    ));
    let tools: Arc<[Tool]> = Arc::from(Vec::new());
    let stepping = cx.update(|cx| {
        ai::step(
            cx.global::<Io>(),
            &gateway,
            vendor,
            conversation,
            (preamble, tools),
            None,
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
    record_spend(model, stepped.spend, cx).await;
    let text = knowledge::unfenced(&stepped.text);
    if text.is_empty() {
        return Err(refused(
            "The model sent back nothing",
            "Try again, or pick another model in Settings › AI.",
        ));
    }
    let read = facts::read_table(text).map_err(|error| {
        refused(
            "The model's facts couldn't be read",
            &format!("{error}. Try again, or pick another model in Settings › AI."),
        )
    })?;
    // Facts about columns the table doesn't have are dropped: the person
    // keeps or undoes each of the rest.
    let (fitted, _) = read.fitted(&ask.table);
    if fitted.is_empty() {
        return Err(refused(
            "The model found nothing to say",
            "Try again with sample rows, or fill the fields in yourself.",
        ));
    }
    Ok(fitted.to_yaml().into())
}

/// Up to [`SAMPLE_ROWS`] rows of `name`, read as the AI and audited.
async fn samples(
    this: &WeakEntity<Assistant>,
    place: &Place,
    rules: &Rules,
    name: &Name,
    cx: &mut AsyncApp,
) -> Result<String, Trouble> {
    super::open_reader(this, cx)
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
                    rules.privacy.personal,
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
    Ok(sequelizer_context::result_text(
        &read.columns,
        &read.rows,
        read.more,
        &read.withheld,
    ))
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
