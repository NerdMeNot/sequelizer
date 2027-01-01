//! The team's saved queries nearest a question, from the store: saved SQL,
//! and the questions kept in Questions. Sent only where query text may be.

use std::sync::Arc;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_context::ask::Saved;
use sequelizer_context::ask::saved::{Care, MOST, may_go, nearest as near};
use sequelizer_engine::Personal;
use sequelizer_store::{Scope, Store};

use super::Grounds;
use crate::local::Local;
use crate::shell::assistant::{Asked, Assistant};

/// Those nearest `question` that the model may be told of; none where the
/// store can't say, as the question stands without them.
pub(super) async fn nearest(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    question: &str,
    cx: &mut AsyncApp,
) -> Arc<[Saved]> {
    let privacy = asked.rules.privacy;
    if !privacy.query_text {
        return Arc::default();
    }
    // Owned by the store's job.
    let (label, database, question) = (
        asked.label.clone(),
        asked.database.clone(),
        Box::<str>::from(question),
    );
    let reading = this.update(cx, |assistant, cx| {
        let place = assistant.place.as_ref()?;
        let (group, of) = place.knowledge.clone();
        Some(cx.global::<Local>().ask(move |store| {
            let here = Scope {
                connection: &label,
                database: &database,
            };
            let everywhere = Scope {
                connection: &group,
                database: &of,
            };
            read(store, here, everywhere, &question)
        }))
    });
    let Some(reading) = reading.ok().flatten() else {
        return Arc::default();
    };
    let found = reading.await.unwrap_or_default();
    this.read_with(cx, |assistant, _| {
        let grounds = Grounds::of(&asked.rules, &assistant.whole);
        let catalogs = (&*assistant.whole, &*assistant.catalog);
        let care = match privacy.personal {
            _ if !privacy.sends_data() => Care::Sounds,
            Personal::Sent => Care::None,
            Personal::Never | Personal::Redacted => Care::Marked,
        };
        found
            .into_iter()
            .filter(|one| may_go(&one.sql, catalogs, &grounds.facts, care))
            .take(MOST)
            .collect()
    })
    .unwrap_or_default()
}

/// The nearest by name, each name once: a question kept in Questions
/// before saved SQL called the same.
fn read(store: &Store, here: Scope<'_>, everywhere: Scope<'_>, question: &str) -> Vec<Saved> {
    // What can't be read is as if it weren't kept.
    let kept = store.questions(everywhere).unwrap_or_default();
    let sql = store.saved_sql(here).unwrap_or_default();
    let names: Vec<&str> = kept
        .iter()
        .map(|one| &*one.name)
        .chain(sql.iter().map(|one| &*one.name))
        .collect();
    let mut found: Vec<Saved> = Vec::new();
    // A few more than are sent, as some may not go.
    for at in near(question, &names).into_iter().take(MOST * 3) {
        let text = match kept.get(at) {
            Some(one) => store.question_asks(one.id).ok().flatten().map(|a| a.sql),
            // Copied: the list is read for this question alone.
            None => sql.get(at - kept.len()).map(|one| one.sql.clone()),
        };
        let Some((name, sql)) = names.get(at).copied().zip(text) else {
            continue;
        };
        if !sql.trim().is_empty() && !found.iter().any(|one| *one.name == *name) {
            found.push(Saved {
                name: name.into(),
                sql,
            });
        }
    }
    found
}
