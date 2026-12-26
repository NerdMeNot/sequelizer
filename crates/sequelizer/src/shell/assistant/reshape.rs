//! A question's answer changed in the person's words, where it stands:
//! one short question to the model, told what the question asks and the
//! tables it reads, never a row. What comes back is checked here and by
//! the server's planner, and put right once; whoever asked reads it as
//! the person, and keeps it only when they say so.

use std::sync::Arc;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::AiScope;
use sequelizer_engine::chart::Chart;
use sequelizer_sql::reshape::{self, Asks, Reshaped};
use sequelizer_sql::{repeats, tables_in, without_home};

use super::ask::Grounds;
use super::draft::{allowed, refused, where_and_how, written};
use super::narrow::Stopped;
use super::unset::Unset;
use super::{Assistant, known, settings_for};
use crate::editor::Source;
use crate::settings::Page;
use crate::shell::questions::sheet::Sheet;
use crate::units::today;
use sequelizer_engine::plan::Explain;

/// The most a query and a few lines take to write.
const WRITTEN: u64 = 2_000;
/// At most this many tables are told: those read, and those they point at.
const TABLES: usize = 8;

/// What the person said of an answer.
pub(in crate::shell) struct Said {
    pub name: Box<str>,
    /// The question as it is asked now, its filters holding what they do.
    pub sheet: Sheet,
    /// The charts its rows can be drawn as now.
    pub suits: Vec<Chart>,
    pub source: Source,
    pub words: Box<str>,
}

/// Changes what `said` asks, or how it is drawn, as its words say.
pub(in crate::shell) async fn reshaped(
    this: &WeakEntity<Assistant>,
    said: &Said,
    cx: &AsyncApp,
) -> Result<Reshaped, Stopped> {
    let (place, rules) = where_and_how(this, cx)?;
    let whole = this
        .read_with(cx, |assistant, _| Arc::clone(&assistant.whole))
        .map_err(|_| refused("The window closed", ""))?;
    let rules = super::compared(rules.await, &place, Arc::clone(&whole), cx).await;
    if let Some(rules) = rules.as_ref().filter(|rules| rules.model.is_none()) {
        return Err(Stopped::Unset(Unset::new(rules.keyless)));
    }
    let (rules, model, vendor) = allowed(rules, false)?;
    let on_settings =
        |said: &str, fix: &str| Stopped::Trouble(refused(said, fix), Some(Page::Connection(None)));
    if !rules.privacy.query_text {
        return Err(on_settings(
            "This connection never sends query text to the AI",
            "The question\u{2019}s SQL is what it would change.",
        ));
    }

    let dialect = said.source.dialect;
    let path: Vec<&str> = said.source.search_path.iter().map(|s| &**s).collect();
    let asks = &said.sheet.asks;
    let Some(told) = tables_told(said, &whole, &rules.scope) else {
        return Err(on_settings(
            "This question reads a table outside what the AI may read here",
            "Settings sets what it may read on this connection.",
        ));
    };

    let grounds = Grounds::of(&rules, &whole, Arc::default());
    let (_, knowledge) = known(&rules.knowledge);
    let about: Vec<String> = told
        .iter()
        .map(|table| {
            let name = table.to_string();
            let card = sequelizer_context::describe(&whole, &name).unwrap_or_default();
            let facts = sequelizer_context::facts_about(&knowledge, &name, "").unwrap_or_default();
            format!("{card}\n{facts}")
        })
        .collect();
    let preamble = reshape::preamble(&Asks {
        name: &said.name,
        sql: &asks.sql,
        blanks: &asks.blanks,
        chart: said.sheet.look.chart,
        suits: &said.suits,
        about: &about.join("\n"),
        engine: &place.engine,
        today: today(),
    });
    let ask = async |words: &str| {
        // Each question's own copies: the second is asked only if needed.
        let asked = (preamble.clone(), words);
        let answer = written(&rules, (model.clone(), vendor), asked, WRITTEN, cx).await;
        let (text, _) = answer.map_err(|trouble| {
            let page = settings_for(&trouble, &model);
            Stopped::Trouble(trouble, page)
        })?;
        let read = reshape::read(&text).map(|read| Reshaped {
            sql: read.sql.map(|sql| without_home(dialect, &sql).into()),
            ..read
        });
        read.ok_or_else(|| {
            Stopped::from(refused(
                "The model\u{2019}s answer couldn\u{2019}t be read",
                "Say it another way.",
            ))
        })
    };

    // What is wrong with a query, for the model to put right.
    let wrong = async |sql: &str| {
        if let Err(wrong) = reshape::check(dialect, sql, &asks.blanks, &told, &whole, &path) {
            return Some(wrong.told());
        }
        let twice = repeats(dialect, sql, &whole, &grounds.facts, &path);
        if let Some(repeat) = twice.first() {
            return Some(format!(
                "{} counts a row of {} once for every row of {} joined to it.",
                repeat.figure, repeat.table, repeat.by
            ));
        }
        // With a filter still to be set there is nothing to plan.
        let filled = said.sheet.asking(sql).sql(dialect, today()).ok()?;
        let planned = place.connection.explain(filled.into(), Explain::Plan).await;
        planned.err().map(|error| error.to_string())
    };

    let first = ask(&said.words).await?;
    let Some(sql) = &first.sql else {
        return Ok(first);
    };
    let Some(why) = wrong(sql).await else {
        return Ok(first);
    };
    let second = ask(&reshape::again(&said.words, sql, &why)).await?;
    match &second.sql {
        Some(sql) => match wrong(sql).await {
            None => Ok(second),
            Some(why) => Err(refused("It couldn\u{2019}t be changed that way", &why).into()),
        },
        None => Ok(second),
    }
}

/// The tables a change may be made with: those the question reads, then
/// those they point at. `None` where it reads one outside `scope`.
fn tables_told(said: &Said, whole: &Catalog, scope: &AiScope) -> Option<Vec<Name>> {
    let path: Vec<&str> = said.source.search_path.iter().map(|s| &**s).collect();
    let mut told = tables_in(said.source.dialect, &said.sheet.asks.sql, whole, &path);
    let may = |table: &Name| scope.allows(&table.schema, &table.table);
    if !told.iter().all(may) {
        return None;
    }
    // What a row can be told apart by is often a table away.
    let near: Vec<Name> = told
        .iter()
        .filter_map(|name| whole.get(name))
        .flat_map(|table| &table.references)
        .map(|reference| reference.target.clone()) // told beside the others
        .collect();
    for table in near {
        if told.len() < TABLES && !told.contains(&table) && may(&table) {
            told.push(table);
        }
    }
    Some(told)
}
