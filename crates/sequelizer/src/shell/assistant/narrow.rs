//! A table's filters said in the person's words: one short question to
//! the model, told the table's columns and what is known of them. Nothing
//! is read for it but the server's own list of a column's values, which
//! stays on this Mac unless AI privacy sends data values here.

use std::sync::Arc;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_ai::Trouble;
use sequelizer_context::Name;
use sequelizer_engine::Personal;
use sequelizer_engine::filter::{Family, Filter};
use sequelizer_sql::narrow::{self, Asks, Held, Narrowed};

use super::draft::{allowed, refused, where_and_how, written};
use super::unset::Unset;
use super::{Assistant, known, settings_for};
use crate::settings::Page;
use crate::units::today;

/// The most a few filters take to write.
const WRITTEN: u64 = 600;
/// What a column holds is known whole when its commonest values are this
/// much of its rows.
const WHOLE: f32 = 0.95;
/// At most this many values of a column are told, and none longer.
const TOLD: usize = 30;
const LONG: usize = 80;

/// What the person said of a table.
pub(in crate::shell) struct Said {
    pub table: Name,
    /// Its columns, name and type.
    pub columns: Vec<(Box<str>, Box<str>)>,
    pub words: Box<str>,
}

/// The words as filters, and one of them whose value the column doesn't
/// hold: only the person can say which was meant.
pub(in crate::shell) struct Answered {
    pub found: Narrowed,
    pub unsure: Option<Filter>,
}

/// Why there is no answer.
pub(in crate::shell) enum Stopped {
    /// Nobody answers here.
    Unset(Unset),
    /// What went wrong, and the page of Settings that puts it right.
    Trouble(Trouble, Option<Page>),
}

impl From<Trouble> for Stopped {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble, None)
    }
}

/// Reads `said` as filters.
pub(in crate::shell) async fn narrowed(
    this: &WeakEntity<Assistant>,
    said: &Said,
    cx: &mut AsyncApp,
) -> Result<Answered, Stopped> {
    let (place, rules) = where_and_how(this, cx)?;
    let whole = this
        .read_with(cx, |assistant, _| Arc::clone(&assistant.whole))
        .map_err(|_| refused("The window closed", ""))?;
    let rules = super::compared(rules.await, &place, Arc::clone(&whole), cx).await;
    if let Some(rules) = rules.as_ref().filter(|rules| rules.model.is_none()) {
        return Err(Stopped::Unset(Unset::new(rules.keyless)));
    }
    let (rules, model, vendor) = allowed(rules, false)?;
    if !rules.scope.allows(&said.table.schema, &said.table.table) {
        let trouble = refused(
            "This table is outside what the AI may read here",
            "Settings sets what it may read on this connection.",
        );
        return Err(Stopped::Trouble(trouble, Some(Page::Connection(None))));
    }

    let name = said.table.to_string();
    let card = sequelizer_context::describe(&whole, &name).unwrap_or_else(|_| {
        // Not in the catalog read last: its columns as its page lists them.
        let columns = said.columns.iter();
        let lines: Vec<String> = columns.map(|(name, of)| format!("{name} {of}")).collect();
        lines.join("\n")
    });
    let (_, knowledge) = known(&rules.knowledge);
    let facts = sequelizer_context::facts_about(&knowledge, &name, "").unwrap_or_default();
    let about = format!("{card}\n{facts}");
    let preamble = narrow::preamble(&Asks {
        table: &said.table,
        about: &about,
        today: today(),
    });
    let ask = async |words: &str, cx: &AsyncApp| {
        // Each question's own copies: the second is asked only if needed.
        let asked = (preamble.clone(), words);
        let answer = written(&rules, (model.clone(), vendor), asked, WRITTEN, cx).await;
        let (text, _) = answer.map_err(|trouble| {
            let page = settings_for(&trouble, &model);
            Stopped::Trouble(trouble, page)
        })?;
        narrow::read(&text, &said.columns).ok_or_else(|| {
            Stopped::from(refused(
                "The model's answer couldn't be read",
                "Say it another way, or pick a column.",
            ))
        })
    };

    let found = ask(&said.words, cx).await?;
    let (found, strange) = check(found, &place, &said.table).await;
    if strange.is_empty() {
        return Ok(Answered {
            found,
            unsure: None,
        });
    }
    // Told what the column does hold, it may know which was meant.
    let told = if rules.privacy.sample_rows > 0 {
        tellable(this, &whole, said, &strange, cx).await
    } else {
        Vec::new()
    };
    if told.is_empty() {
        return Ok(parted(found, &strange));
    }
    let held: Vec<Held<'_>> = told
        .iter()
        .map(|held| Held {
            column: &held.column,
            values: &held.values,
        })
        .collect();
    let again = ask(&narrow::again(&said.words, &held), cx).await?;
    let columns: Vec<&str> = held.iter().map(|held| held.column).collect();
    let found = narrow::settled(found, again, &columns);
    let (found, strange) = check(found, &place, &said.table).await;
    Ok(parted(found, &strange))
}

/// A column asked for a value it doesn't hold, and those it does.
struct Strange {
    column: Box<str>,
    values: Vec<Box<str>>,
}

/// Spells each value as its column has it, and finds the columns that
/// hold a few values and not the one asked for. Read from the server's
/// statistics, as the person.
async fn check(found: Narrowed, place: &super::Place, table: &Name) -> (Narrowed, Vec<Strange>) {
    let mut strange = Vec::new();
    let mut filters = Vec::with_capacity(found.filters.len());
    for filter in found.filters {
        let family = Family::of(&filter.type_name);
        let is_word = matches!(family, Family::Text | Family::Other);
        if !is_word || narrow::wanted(&filter.test).is_empty() {
            filters.push(filter);
            continue;
        }
        let common = place
            .connection
            .common_values(&table.schema, &table.table, &filter.column)
            .await
            // Without statistics it stands as the model wrote it.
            .unwrap_or_default();
        let share: f32 = common.iter().map(|(_, share)| share).sum();
        let values: Vec<Box<str>> = common.into_iter().map(|(value, _)| value).collect();
        let (test, all) = narrow::spelled(filter.test, &values);
        if !all && share >= WHOLE {
            strange.push(Strange {
                column: filter.column.clone(), // the filter keeps its own
                values,
            });
        }
        filters.push(Filter { test, ..filter });
    }
    (Narrowed { filters, ..found }, strange)
}

/// Of `strange`, what may be told to a model: never a column about a
/// person, whatever AI privacy says, nor a long list.
async fn tellable(
    this: &WeakEntity<Assistant>,
    whole: &sequelizer_context::Catalog,
    said: &Said,
    strange: &[Strange],
    cx: &mut AsyncApp,
) -> Vec<Strange> {
    // Where the marks can't be read, nothing is told.
    let Ok((_, marked)) = super::withheld(this, Personal::Never, cx).await else {
        return Vec::new();
    };
    let commented = |column: &str| {
        whole
            .get(&said.table)
            .and_then(|table| table.columns.iter().find(|c| *c.name == *column))
            // One the catalog doesn't know may be anything.
            .is_none_or(|column| {
                let comment = column.comment.as_deref().unwrap_or_default();
                comment.to_lowercase().contains("[pii]")
            })
    };
    let is_marked = |column: &str| {
        marked.columns().iter().any(|one| {
            *one.schema == *said.table.schema
                && *one.table == *said.table.table
                && *one.column == *column
        })
    };
    strange
        .iter()
        .filter(|one| !is_marked(&one.column) && !commented(&one.column))
        .filter(|one| {
            one.values.len() <= TOLD && one.values.iter().all(|v| v.chars().count() <= LONG)
        })
        .map(|one| Strange {
            // The question's own copies.
            column: one.column.clone(),
            values: one.values.clone(),
        })
        .collect()
}

/// `found` with the first filter nobody's rows would pass set apart.
fn parted(found: Narrowed, strange: &[Strange]) -> Answered {
    let is_strange = |filter: &Filter| {
        strange.iter().any(|one| {
            one.column == filter.column
                && narrow::wanted(&filter.test)
                    .iter()
                    .any(|value| !one.values.contains(value))
        })
    };
    let (mut unsure, sure): (Vec<Filter>, Vec<Filter>) =
        found.filters.into_iter().partition(is_strange);
    let first = (!unsure.is_empty()).then(|| unsure.remove(0));
    // One is asked about; what is left of the others is said.
    let left = unsure.iter().map(|filter| filter.describe().into());
    let left_out = found.left_out.into_iter().chain(left).collect();
    Answered {
        found: Narrowed {
            filters: sure,
            left_out,
        },
        unsure: first,
    }
}
