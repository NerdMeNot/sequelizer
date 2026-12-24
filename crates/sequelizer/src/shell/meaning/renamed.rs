//! A column a migration renamed (the board "Renamed columns"): one
//! question on the table's Meaning tab, "Is `tracking_number` what
//! `tracking` was?", and after Same thing one line that every environment
//! reads by its own name (`sequelizer-context`'s `renamed`, the rules).
//! What the question goes on is the lists of columns kept on this Mac:
//! nothing is read from a database, and nothing is sent.

use std::collections::BTreeMap;

use gpui::{Context, Div, ParentElement, Styled, div, prelude::*, px, rgb, rgba};
use sequelizer_context::atlas::{Ledger, Mark, Source};
use sequelizer_context::facts::{self, Facts};
use sequelizer_context::renamed::{self, Likely, Names};
use sequelizer_context::{Catalog, Name, Table, knowledge};
use sequelizer_store::{Environment, Error, SavedConnection, Scope, Store};

use super::Meaning;
use super::fit::keep_here;
use super::table::TableMeaning;
use crate::shell::meaning::kept::Place;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// The database on another environment, as last read on this Mac.
pub(in crate::shell) struct Other {
    pub name: Box<str>,
    /// Further on in the pipeline than this window's.
    pub later: bool,
    pub catalog: Catalog,
    pub saved: SavedConnection,
}

/// The database's other environments that were ever opened here, in
/// pipeline order.
pub(in crate::shell) fn others(
    store: &Store,
    group: i64,
    here: &Environment,
) -> Result<Vec<Other>, Error> {
    let order = store.environments()?;
    let at = |id: i64| order.iter().position(|e| e.id == id);
    let mut saved = store.connections()?;
    saved.retain(|c| c.group.id == group && c.environment.id != here.id && !c.replica);
    saved.sort_by_key(|c| at(c.environment.id));
    let mut all = Vec::new();
    for one in saved {
        let scope = Scope {
            connection: &one.name,
            database: &one.database,
        };
        if let Some((_, catalog)) = store.load_catalog(scope)? {
            all.push(Other {
                later: at(one.environment.id) > at(here.id),
                // Named by it wherever it is said.
                name: one.environment.name.clone(),
                catalog,
                saved: one,
            });
        }
    }
    Ok(all)
}

fn has(table: &Table, column: &str) -> bool {
    table.columns.iter().any(|c| *c.name == *column)
}

/// Whether `facts` describes a column `table` doesn't have here.
fn lacks(facts: &Facts, table: &Table) -> bool {
    let gone = |c: &&facts::ColumnFacts| !c.is_empty() && !has(table, &c.name);
    facts.columns.iter().any(|c| gone(&c))
}

/// The database's other environments, as last read on this Mac, whose
/// `table` has no `column`.
pub(super) fn without(
    store: &Store,
    place: &Place,
    table: &Name,
    column: &str,
) -> Result<Vec<Box<str>>, Error> {
    let (Some((group, _)), Some(here)) = (place.group, &place.environment) else {
        return Ok(Vec::new());
    };
    let all = others(store, group, here)?.into_iter();
    Ok(all
        .filter(|o| o.catalog.get(table).is_some_and(|t| !has(t, column)))
        .map(|o| o.name)
        .collect())
}

/// The columns of `table` that look renamed: against the other
/// environments, and the table as it was when it was described.
fn looks(
    store: &Store,
    scope: Scope<'_>,
    (table, facts): (&Table, &Facts),
    others: &[Other],
    ledger: &Ledger,
) -> Result<Vec<Likely>, Error> {
    if !lacks(facts, table) {
        return Ok(Vec::new());
    }
    let name = &table.name;
    let there = others.iter().filter_map(|other| other.catalog.get(name));
    let then = store.knowledge_versions(scope, Some(name))?;
    let shapes = then
        .iter()
        .filter_map(|version| Some(knowledge::shaped(name, version.shape.as_deref()?)));
    let had: Vec<Table> = there.cloned().chain(shapes).collect();
    Ok(renamed::likely(facts, table, &had, ledger))
}

/// One question about a table: what looks renamed, and how it is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    pub likely: Likely,
    /// The environment not migrated to yet that this one is behind: it
    /// has the name the line is kept under.
    ahead: Option<Box<str>>,
    /// Why it looks so, and who still has the old name.
    pub why: String,
}

impl Asked {
    fn of(likely: Likely, table: &Name, others: &[Other]) -> Self {
        let with: Vec<&Other> = others
            .iter()
            .filter(|o| o.catalog.get(table).is_some_and(|t| has(t, &likely.was)))
            .collect();
        // Every one that has the other name is earlier in the pipeline:
        // the change is on its way here, or came undone.
        let ahead = with
            .last()
            .filter(|_| with.iter().all(|o| !o.later))
            .map(|o| o.name.clone());
        let still = with.iter().rfind(|o| o.later);
        let why = still.map_or_else(
            || likely.why().to_owned(),
            |o| format!("{} It is still {} on {}.", likely.why(), likely.was, o.name),
        );
        Self { likely, ahead, why }
    }

    /// The question's words around the two names.
    fn words(&self) -> [String; 2] {
        match &self.ahead {
            Some(there) => [" what ".to_owned(), format!(" is on {there}?")],
            None => [" what ".to_owned(), " was?".to_owned()],
        }
    }
}

/// What the pages say of renamed columns.
#[derive(Default)]
pub(super) struct Renames {
    asked: BTreeMap<Name, Vec<Asked>>,
    /// By table and its column here: "tracking on production".
    elsewhere: BTreeMap<(Name, Box<str>), String>,
}

impl Renames {
    /// The first question about `table`.
    pub fn first(&self, table: &Name) -> Option<&Asked> {
        self.asked.get(table)?.first()
    }

    /// What another environment calls `column` of `table`.
    pub fn elsewhere(&self, table: &Name, column: &str) -> Option<&str> {
        let key = (table.clone(), column.into());
        self.elsewhere.get(&key).map(String::as_str)
    }
}

/// `facts` and `ledger` are under the names here.
pub(super) fn read(
    store: &Store,
    place: &Place,
    catalog: &Catalog,
    facts: &BTreeMap<Name, Facts>,
    ledger: &Ledger,
) -> Result<Renames, Error> {
    let named = |facts: &Facts| facts.columns.iter().any(|c| !c.also.is_empty());
    let about: Vec<(&Table, &Facts)> = facts
        .iter()
        .filter_map(|(name, facts)| Some((catalog.get(name)?, facts)))
        .filter(|(table, facts)| named(facts) || lacks(facts, table))
        .collect();
    let mut renames = Renames::default();
    if about.is_empty() {
        return Ok(renames);
    }
    let others = match (place.group, &place.environment) {
        (Some((group, _)), Some(here)) => others(store, group, here)?,
        _ => Vec::new(),
    };
    for (table, facts) in about {
        let name = &table.name;
        let asked: Vec<Asked> = looks(store, place.scope(), (table, facts), &others, ledger)?
            .into_iter()
            .map(|likely| Asked::of(likely, name, &others))
            .collect();
        if !asked.is_empty() {
            renames.asked.insert(name.clone(), asked);
        }
        for column in &table.columns {
            // The last in the pipeline that differs: production, usually.
            let there = others.iter().rev().find_map(|other| {
                let there = other.catalog.get(name)?;
                let called = renamed::elsewhere(facts, &column.name, there)?;
                Some(format!("{called} on {}", other.name))
            });
            if let Some(there) = there {
                renames
                    .elsewhere
                    .insert((name.clone(), column.name.clone()), there);
            }
        }
    }
    Ok(renames)
}

/// `facts`, as they are here, for an answer: a column that looks like
/// one that is personal or not to be read is told as that too.
pub(super) fn guarded(
    store: &Store,
    scope: Scope<'_>,
    (group, here): (Option<i64>, &Environment),
    (table, facts): (&Table, &Facts),
    ledger: &Ledger,
) -> Result<Facts, Error> {
    let protects = |c: &&facts::ColumnFacts| c.personal || c.avoid;
    let mut closed = facts.columns.iter().filter(protects).peekable();
    if closed.peek().is_none() {
        return Ok(facts.clone());
    }
    let likely = if closed.any(|c| !has(table, &c.name)) {
        let others = match group {
            Some(group) => others(store, group, here)?,
            None => Vec::new(),
        };
        looks(store, scope, (table, facts), &others, ledger)?
    } else {
        Vec::new()
    };
    Ok(renamed::guarded(facts, table, &likely))
}

/// The names `table`'s columns go by here, from what is kept now.
pub(in crate::shell) fn names(
    store: &Store,
    scope: Scope<'_>,
    catalog: &Catalog,
    table: &Name,
) -> Result<Names, Error> {
    let kept = store
        .knowledge(scope, Some(table))?
        .and_then(|k| facts::read_table(&k.text).ok())
        .unwrap_or_default();
    Ok(Names::of(&[(table.clone(), kept)].into(), catalog))
}

/// "Same thing": one line with both names, as the person's word.
fn keep_same(
    store: &mut Store,
    place: &Place,
    table: &Table,
    likely: &Likely,
) -> Result<(), Error> {
    let Some(kept) = store.knowledge(place.scope(), Some(&table.name))? else {
        return Ok(());
    };
    let before = facts::read_table(&kept.text).unwrap_or_default();
    if before.column(&likely.was).is_none() {
        return Ok(());
    }
    let after = renamed::joined(&before, &likely.was, &likely.now);
    let what = format!("You said {} is what {} was", likely.now, likely.was);
    let shape = knowledge::shape(table);
    keep_here(
        store,
        place,
        &table.name,
        Some(&shape),
        &after,
        (&what, false),
    )
}

impl Meaning {
    /// What a person said of a column that looks renamed.
    pub(super) fn settle_renamed(
        &self,
        name: &Name,
        likely: Likely,
        same: bool,
        cx: &Context<Self>,
    ) {
        let Some(table) = self.catalog.as_ref().and_then(|c| c.get(name)) else {
            return;
        };
        // The store's job owns what it keeps.
        let table = table.clone();
        self.keep(
            move |store, place| {
                if same {
                    return keep_same(store, place, &table, &likely);
                }
                let apart = Mark::new(Source::Told, std::time::SystemTime::now()).by("you");
                store.mark_facts(place.scope(), &table.name, &[(likely.key(), apart)])
            },
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
    }
}

/// The question, over the table's lines.
pub(super) fn question(asked: &Asked, palette: &Palette, cx: &Context<TableMeaning>) -> Div {
    let [middle, end] = asked.words();
    let name = |name: &str| div().mono().child(name.to_owned());
    let answer = |same: bool| {
        // The press's own copy.
        let likely = asked.likely.clone();
        cx.listener(
            move |view: &mut TableMeaning, _: &gpui::ClickEvent, _, cx| {
                view.settle_renamed(&likely, same, cx);
            },
        )
    };
    div()
        .flex_none()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgba((palette.accent << 8) | 0x40))
        .bg(rgba((palette.accent << 8) | 0x12))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .whitespace_nowrap()
                        .body()
                        .semibold()
                        .child("Is\u{a0}")
                        .child(name(&asked.likely.now))
                        .child(middle.replace(' ', "\u{a0}"))
                        .child(name(&asked.likely.was))
                        .child(end.replace(' ', "\u{a0}")),
                )
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(asked.why.clone()),
                ),
        )
        .child(
            Button::new("renamed-apart", "Different things")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "renamed-apart".to_owned())
                .on_click(answer(false)),
        )
        .child(
            Button::new("renamed-same", "Same thing")
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "renamed-same".to_owned())
                .on_click(answer(true)),
        )
}

/// What another environment calls a line's column, beside its mark.
pub(super) fn elsewhere(called: &str, palette: &Palette) -> Div {
    div()
        .debug_selector(|| "renamed-elsewhere".to_owned())
        .flex_none()
        .px(px(S2))
        .py(px(1.))
        .rounded(px(RADIUS_SMALL))
        .bg(rgba((palette.warning << 8) | 0x24))
        .caption()
        .text_color(rgb(palette.warning))
        .child(called.to_owned())
}
