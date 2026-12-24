//! "The data says otherwise": what a person says or changes is held
//! against the rows before it is kept (`sequelizer-context`'s `against`,
//! the rules), through the AI's read-only session, audited, nothing of it
//! sent to a model. What the rows speak against isn't kept until the
//! person has seen the figures: left as it was, or kept all the same, for
//! this environment alone where there are others. Where rows may not be
//! read, or a read fails, everything is kept as said.

use std::sync::Arc;

use gpui::{
    AsyncApp, Context, Div, ParentElement, SharedString, Styled, Task, WeakEntity, div, px, rgb,
};
use sequelizer_context::against::{self, Objection};
use sequelizer_context::facts::{Facts, Field};
use sequelizer_context::meaning::ColumnEdit;
use sequelizer_context::{Name, Table};
use sequelizer_store::Error;

use super::data::{self, Known};
use super::fit;
use super::steps::EDITED;
use super::{CLOSED, Meaning};
use crate::assets::Icon;
use crate::local::Local;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::draft;
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::icon;

/// The most reads one sentence is worth.
const LOOKS: usize = 8;

/// What the rows say against what `after` newly says of `table`.
pub(super) async fn check(
    owner: &WeakEntity<Meaning>,
    assistant: &WeakEntity<Assistant>,
    table: &Table,
    (before, after): (&Facts, &Facts),
    cx: &mut AsyncApp,
) -> Vec<Objection> {
    let may = owner.read_with(cx, |meaning, _| {
        let known = meaning.known.as_ref();
        known.is_some_and(|known| known.model.is_some() && known.values.is_ok())
    });
    if !may.unwrap_or(false) {
        return Vec::new();
    }
    let mut found: Vec<(Field, Vec<Box<str>>)> = Vec::new();
    for look in against::looks(table, before, after).into_iter().take(LOOKS) {
        let sql = sequelizer_pg::atlas::probe_sql(&table.name, &look.probe);
        // A read that can't run (a timeout, a withheld column) says
        // nothing against it.
        let Ok(rows) = draft::check(assistant, &sql, cx).await else {
            continue;
        };
        let Some(seen) = sequelizer_pg::atlas::seen(&look.probe, &rows) else {
            continue;
        };
        let why = against::refutes(&look, before, after, &seen);
        found.push((look.field, why));
    }
    against::objections(&table.name, (before, after), found)
}

/// The fields `objections` hold back.
pub(super) fn held(objections: &[Objection]) -> Vec<Field> {
    // The store's job owns them.
    objections
        .iter()
        .flat_map(|objection| objection.fields.iter().cloned())
        .collect()
}

/// Keeps `column`'s line as a person changed it, but for what the rows
/// speak against: that, or what is wrong with the line.
pub(super) async fn keep_edit(
    owner: &WeakEntity<Meaning>,
    name: Name,
    column: Box<str>,
    (edit, alone): (ColumnEdit, bool),
    cx: &mut AsyncApp,
) -> Result<Vec<Objection>, SharedString> {
    let closed = || SharedString::from(CLOSED);
    let not_kept = |error: Error| SharedString::from(format!("Not kept: {error}"));
    let (assistant, place, catalog) = owner
        .read_with(cx, |meaning, _| {
            let catalog = Arc::clone(meaning.catalog.as_ref()?);
            // The task's own copies.
            Some((meaning.assistant.clone(), meaning.place.clone(), catalog))
        })
        .ok()
        .flatten()
        .ok_or_else(closed)?;
    let said = Arc::new((name, column, edit));
    let (words, tables, at) = (Arc::clone(&said), Arc::clone(&catalog), place.clone());
    let (before, after) = cx
        .update(|cx| {
            cx.global::<Local>().ask(move |store| {
                let (name, column, edit) = &*words;
                data::edited(store, &at, &tables, name, column, edit)
            })
        })
        .await
        .ok_or_else(closed)?
        .map_err(not_kept)??;
    let objections = match catalog.get(&said.0) {
        Some(table) => check(owner, &assistant, table, (&before, &after), cx).await,
        None => Vec::new(),
    };
    let held = held(&objections);
    cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            let (name, column, edit) = &*said;
            data::keep_edit(
                store,
                &place,
                &catalog,
                (name, column),
                (edit, alone),
                &held,
            )
        })
    })
    .await
    .ok_or_else(closed)?
    .map_err(not_kept)??;
    owner.update(cx, Meaning::changed).ok();
    Ok(objections)
}

/// What History says of a column's line kept all the same.
pub(super) fn edited(column: &str) -> String {
    format!("{EDITED}{column}")
}

impl Meaning {
    /// The environment something can be kept for alone, where the
    /// database has others.
    pub(in crate::shell) fn alone_here(&self) -> Option<Box<str>> {
        let environment = self.place.environment.as_ref()?;
        let many = |known: &Known| known.environments.len() > 1;
        (self.place.group.is_some() && self.known.as_ref().is_some_and(many))
            .then(|| environment.name.clone())
    }

    /// Keeps what the rows speak against all the same, as the person's:
    /// for this environment alone where there are others. What that did,
    /// or why it couldn't be.
    pub(in crate::shell) fn keep_mine(
        &self,
        objections: Vec<Objection>,
        what: String,
        cx: &Context<Self>,
    ) -> Task<Result<SharedString, SharedString>> {
        let alone = self.alone_here();
        let here_only = alone.is_some();
        // The job's own copies.
        let place = self.place.clone();
        let Some(catalog) = self.catalog.as_ref().map(Arc::clone) else {
            return Task::ready(Err(CLOSED.into()));
        };
        let keeping = cx.global::<Local>().ask(move |store| {
            data::keep_mine(store, &place, &catalog, (&objections, &what), here_only)
        });
        cx.spawn(async move |meaning, cx| {
            let kept = keeping.await;
            meaning.update(cx, Self::changed).ok();
            match kept {
                Some(Ok(())) => Ok(alone.map_or_else(
                    || "Kept as you said.".into(),
                    |name| format!("Kept for {name} only.").into(),
                )),
                Some(Err(error)) => Err(format!("Not kept: {error}").into()),
                None => Err(CLOSED.into()),
            }
        })
    }

    /// Lets go of what was said of `line` for this environment alone:
    /// the line all of them share is used here again.
    pub(super) fn take_back_here(&self, name: &Name, line: &str, cx: &Context<Self>) {
        // The job's own copies.
        let (name, line) = (name.clone(), Box::<str>::from(line));
        let catalog = self.catalog.as_ref().map(Arc::clone);
        self.keep(
            move |store, place| match (&place.environment, &catalog) {
                (Some(here), Some(catalog)) => {
                    fit::unchoose(store, (place.scope(), here.id), catalog, (&name, &line))
                }
                _ => Ok(()),
            },
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
    }
}

/// The button that keeps it all the same.
pub(in crate::shell) fn mine_label(alone: Option<&str>) -> SharedString {
    alone.map_or_else(
        || "Keep mine".into(),
        |name| format!("Keep mine, on {name} only").into(),
    )
}

/// What was said and what the rows say, a sentence each.
pub(in crate::shell) fn says_otherwise(objections: &[Objection], palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(Icon::Alert, ICON, palette.warning))
                .child(div().body().semibold().child("The data says otherwise")),
        )
        .children(objections.iter().map(|objection| {
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("Not kept yet: {}", objection.line)),
                )
                .children(
                    objection
                        .why
                        .iter()
                        .map(|why| div().body().child(why.to_string())),
                )
        }))
}
