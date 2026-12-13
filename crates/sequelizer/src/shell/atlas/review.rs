//! To review (U5): every fact waiting for a person, a field at a time,
//! grouped by table: drafted by the AI, worked out on this Mac from names
//! and keys, learned from the person's own queries, about a column that
//! is gone, or kept but failing its newest check. Each is kept (↩),
//! edited on its table's form (E), dropped (⌫) or skipped for now (→),
//! with what it was based on beside it.

use std::time::SystemTime;

use gpui::{
    AnyElement, App, Context, Div, KeyBinding, ParentElement, Styled, Window, actions, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::atlas::{Check, Mark, Source, without};
use sequelizer_context::facts::{self, Facts, Field};
use sequelizer_store::Scope;

use super::data::{self, Item, Pile, Ready};
use super::map::seconds;
use super::{AtlasView, Page, source_pill, tint};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};
use crate::units;

actions!(atlas, [KeepItem, DropItem, SkipItem, EditItem]);

/// The queue's keys: only while To review is shown.
pub(in crate::shell) fn bind_keys(cx: &mut App) {
    let context = Some("AtlasReview");
    cx.bind_keys([
        KeyBinding::new("enter", KeepItem, context),
        KeyBinding::new("e", EditItem, context),
        KeyBinding::new("backspace", DropItem, context),
        KeyBinding::new("right", SkipItem, context),
    ]);
}

/// The queue's width.
const QUEUE: f32 = 340.;

/// The queue's place: its filter, the item shown, what was skipped.
#[derive(Default)]
pub(super) struct Reviewing {
    pile: Option<Pile>,
    /// The item shown, by its key.
    at: Option<String>,
    /// Items skipped this time, by key: last in the queue.
    skipped: Vec<String>,
}

impl Reviewing {
    fn pile(&self) -> Pile {
        self.pile.unwrap_or(Pile::All)
    }

    /// The queue in order: grouped by table, skipped ones last.
    fn queue<'r>(&self, ready: &'r Ready) -> Vec<&'r Item> {
        let pile = self.pile();
        let mut items: Vec<&Item> = ready.review.iter().filter(|i| pile.holds(i)).collect();
        items.sort_by_key(|i| (self.skipped.contains(&i.key()), i.table().clone()));
        items
    }

    /// After a read: the item shown stays if it is still there, else
    /// the first.
    pub(super) fn settle(&mut self, ready: Option<&Ready>) {
        let Some(ready) = ready else {
            return;
        };
        let queue = self.queue(ready);
        let still = self
            .at
            .as_ref()
            .is_some_and(|key| queue.iter().any(|i| i.key() == *key));
        if !still {
            self.at = queue.first().map(|i| i.key());
        }
    }

    fn shown<'r>(&self, ready: &'r Ready) -> Option<&'r Item> {
        let queue = self.queue(ready);
        self.at
            .as_ref()
            .and_then(|key| queue.iter().find(|i| i.key() == *key).copied())
            .or_else(|| queue.first().copied())
    }

    /// The item after `key` in the queue.
    fn after(&self, ready: &Ready, key: &str) -> Option<String> {
        let queue = self.queue(ready);
        let at = queue.iter().position(|i| i.key() == key)?;
        queue
            .get(at + 1)
            .or_else(|| at.checked_sub(1).and_then(|b| queue.get(b)))
            .map(|i| i.key())
    }

    pub(super) fn on_keep(
        view: &mut AtlasView,
        _: &KeepItem,
        _: &mut Window,
        cx: &mut Context<AtlasView>,
    ) {
        view.decide(Decision::Keep, cx);
    }

    pub(super) fn on_drop(
        view: &mut AtlasView,
        _: &DropItem,
        _: &mut Window,
        cx: &mut Context<AtlasView>,
    ) {
        view.decide(Decision::Drop, cx);
    }

    pub(super) fn on_skip(
        view: &mut AtlasView,
        _: &SkipItem,
        _: &mut Window,
        cx: &mut Context<AtlasView>,
    ) {
        view.decide(Decision::Skip, cx);
    }

    pub(super) fn on_edit(
        view: &mut AtlasView,
        _: &EditItem,
        window: &mut Window,
        cx: &mut Context<AtlasView>,
    ) {
        view.edit_item(window, cx);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Keep,
    Drop,
    Skip,
}

impl AtlasView {
    /// Keeps, drops or skips the item shown, then shows the next.
    pub(super) fn decide(&mut self, decision: Decision, cx: &mut Context<Self>) {
        if self.page != Page::Review {
            return;
        }
        let Some(ready) = self.ready() else {
            return;
        };
        let Some(item) = self.review.shown(ready).cloned() else {
            return;
        };
        let key = item.key();
        let next = self.review.after(ready, &key);
        if decision == Decision::Skip {
            self.review.skipped.push(key);
            self.review.at = next;
            cx.notify();
            return;
        }
        let shape = ready
            .catalog
            .as_ref()
            .and_then(|c| c.get(item.table()))
            .map(sequelizer_context::knowledge::shape);
        let kept = ready.facts(item.table()).cloned().unwrap_or_default();
        let proposal = ready
            .proposals
            .get(item.table())
            .map(|(f, p)| (f.clone(), p.clone()));
        self.review.at = next;
        self.write(
            move |store, scope| match decision {
                Decision::Keep => keep(store, scope, &item, &kept, proposal, shape.as_deref()),
                Decision::Drop | Decision::Skip => drop(store, scope, &item, &kept, proposal),
            },
            cx,
        );
    }

    /// Opens the item's table on its form.
    fn edit_item(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Review {
            return;
        }
        let Some(table) = self
            .ready()
            .and_then(|r| self.review.shown(r))
            .map(|i| i.table().clone())
        else {
            return;
        };
        self.open_table(&table, cx);
        if let Some(page) = &self.table {
            page.knowledge.update(
                cx,
                super::super::table::knowledge::KnowledgeView::open_facts_form,
            );
        }
    }

    pub(super) fn review_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let queue = self.review.queue(ready);
        let shown = self.review.shown(ready);
        let piles = Pile::ALL.map(|pile| {
            let n = ready.review.iter().filter(|i| pile.holds(i)).count();
            (pile, format!("{} {n}", pile.words()), None)
        });
        let rows = self.queue_rows(&queue, shown, palette, cx);
        let empty = queue.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(S6))
                    .pt(px(S4))
                    .pb(px(S3))
                    .flex()
                    .items_center()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().headline().child("To review"))
                            .child(div().tabular().text_color(rgb(palette.muted)).child(
                                match ready.review.len() {
                                    0 => "Nothing waits: every fact is kept or dropped.".to_owned(),
                                    1 => "1 fact waits. Nothing reaches an answer until it is kept.".to_owned(),
                                    n => format!("{n} facts wait. Nothing reaches an answer until it is kept."),
                                },
                            )),
                    )
                    .child(segmented(
                        palette,
                        "review-pile",
                        piles,
                        self.review.pile(),
                        cx,
                        |view: &mut Self, pile, _, cx| {
                            view.review.pile = Some(pile);
                            view.review.at = None;
                            view.settle_review();
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .id("review-queue")
                            .w(px(QUEUE))
                            .flex_none()
                            .h_full()
                            .overflow_y_scroll()
                            .pb(px(S3))
                            .border_r_1()
                            .border_color(rgb(palette.border))
                            .children(rows),
                    )
                    .child(
                        div()
                            .id("review-item")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .p(px(S6))
                            .map(|d| match shown {
                                Some(item) if !empty => d.child(Self::item_card(item, ready, palette, cx)),
                                _ => d.child(
                                    div()
                                        .text_color(rgb(palette.muted))
                                        .child("Nothing to review here."),
                                ),
                            }),
                    ),
            )
            .into_any_element()
    }

    /// The queue's rows, a heading at each table.
    fn queue_rows(
        &self,
        queue: &[&Item],
        shown: Option<&Item>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut last: Option<&Name> = None;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (at, item) in queue.iter().enumerate() {
            if last != Some(item.table()) {
                rows.push(
                    div()
                        .px(px(S3))
                        .pt(px(S3))
                        .pb(px(S1))
                        .caption()
                        .semibold()
                        .mono()
                        .text_color(rgb(palette.muted))
                        .child(item.table().to_string())
                        .into_any_element(),
                );
                last = Some(item.table());
            }
            let on = shown.is_some_and(|s| s.key() == item.key());
            let key = item.key();
            let skipped = self.review.skipped.contains(&key);
            rows.push(
                div()
                    .id(("review-item", at))
                    .debug_selector(move || format!("review-item-{at}"))
                    .mx(px(S2))
                    .px(px(S2))
                    .min_h(px(CARD_ROW - 6.))
                    .py(px(S1))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(palette.chip)))
                    .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                    .when(skipped, |d| d.opacity(0.6))
                    .child(pile_dot(item, palette))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .small()
                            .truncate()
                            .child(item.words()),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.review.at = Some(key.clone());
                        window.focus(&view.focus, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        rows
    }

    fn item_card(item: &Item, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let (source, by, evidence, check) = match item {
            Item::Proposed {
                source,
                by,
                evidence,
                check,
                ..
            } => (Some(*source), by.clone(), evidence.clone(), check.clone()),
            Item::Suggested {
                source, evidence, ..
            } => (Some(*source), None, evidence.clone(), None),
            Item::Gone { .. } => (None, None, Vec::new(), None),
            Item::Failed { check, .. } => (None, None, Vec::new(), Some(check.clone())),
        };
        let (keep, drop) = match item {
            Item::Gone { .. } => ("Remove its facts", None),
            Item::Failed { .. } => ("Keep it anyway", Some("Remove it")),
            Item::Proposed { .. } | Item::Suggested { .. } => ("Keep", Some("Drop")),
        };
        let table = item.table().clone();
        let what = match item {
            Item::Proposed { .. } => "Proposed",
            Item::Suggested {
                source: Source::Learned,
                ..
            } => "Learned from your queries",
            Item::Suggested { .. } => "Worked out on this Mac",
            Item::Gone { .. } => "Out of date",
            Item::Failed { .. } => "Failed its check",
        };
        let codes = codes_of(item, ready);
        div()
            .max_w(px(760.))
            .flex()
            .items_start()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(
                                div()
                                    .id("review-table")
                                    .mono()
                                    .text_color(rgb(palette.accent))
                                    .cursor_pointer()
                                    .child(table.to_string())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.open_table(&table, cx);
                                    })),
                            )
                            .child(div().caption().text_color(rgb(palette.muted)).child(what)),
                    )
                    .child(div().title().child(item.words()))
                    .children(codes.map(|rows| codes_table(&rows, palette)))
                    .children(check.as_ref().map(|c| check_line(c, palette)))
                    .child(decisions(keep, drop, palette, cx)),
            )
            .child(evidence_panel(
                source,
                by.as_deref(),
                &evidence,
                check.as_ref(),
                palette,
            ))
    }
}

/// A dot in the pile's colour.
fn pile_dot(item: &Item, palette: &Palette) -> Div {
    let color = match item.kind() {
        Pile::Drafted | Pile::All => palette.purple,
        Pile::Inferred => palette.grey,
        Pile::Learned => palette.blue,
        Pile::Gone => palette.warning,
        Pile::Failed => palette.danger,
    };
    crate::ui::dot(color, 7.)
}

/// For a code: every code of its column, kept and proposed, the item's
/// own marked.
fn codes_of(item: &Item, ready: &Ready) -> Option<Vec<(String, String, bool)>> {
    let (table, column, value) = match item {
        Item::Proposed { table, change, .. } => match &change.field {
            Field::Code(c, v) => (table, c, v),
            _ => return None,
        },
        Item::Suggested {
            table,
            field: Field::Code(c, v),
            ..
        } => (table, c, v),
        _ => return None,
    };
    let kept = ready.facts(table);
    let proposed = ready.proposals.get(table).map(|(f, _)| f);
    let mut rows: Vec<(String, String, bool)> = Vec::new();
    for facts in [kept, proposed].into_iter().flatten() {
        if let Some(c) = facts.column(column) {
            for code in &c.codes {
                if !rows.iter().any(|(v, _, _)| **v == *code.value) {
                    rows.push((
                        code.value.to_string(),
                        code.means.to_string(),
                        *code.value == **value,
                    ));
                }
            }
        }
    }
    rows.sort_by(|a, b| natural(&a.0).cmp(&natural(&b.0)));
    (rows.len() > 1).then_some(rows)
}

/// Numbers by value, words after them.
fn natural(value: &str) -> (bool, i64, &str) {
    match value.parse::<i64>() {
        Ok(n) => (false, n, value),
        Err(_) => (true, 0, value),
    }
}

fn codes_table(rows: &[(String, String, bool)], palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.line))
        .children(rows.iter().map(|(value, means, this)| {
            div()
                .px(px(S3))
                .py(px(3.))
                .flex()
                .gap(px(S3))
                .when(*this, |d| d.bg(tint(palette.accent, 0.10)).semibold())
                .child(div().w(px(60.)).mono().small().child(value.clone()))
                .child(div().flex_1().small().child(means.clone()))
        }))
}

/// "Checked on staging · values have decimals: range 1.5–1,240,000".
fn check_line(check: &Check, palette: &Palette) -> Div {
    let now = seconds(SystemTime::now());
    let (mark, color) = if check.ok {
        ("✓", palette.ok)
    } else {
        ("✗", palette.danger)
    };
    div()
        .flex()
        .gap(px(S2))
        .small()
        .text_color(rgb(color))
        .child(mark)
        .child(div().flex_1().child(format!(
            "Checked on {} {} · {}",
            check.environment,
            units::ago(now, seconds(check.at)),
            check.note
        )))
}

fn evidence_panel(
    source: Option<Source>,
    by: Option<&str>,
    evidence: &[Box<str>],
    check: Option<&Check>,
    palette: &Palette,
) -> Div {
    div()
        .w(px(240.))
        .flex_none()
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .rounded(px(RADIUS_LARGE))
        .bg(tint(palette.muted, 0.06))
        .child(
            div()
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child("EVIDENCE"),
        )
        .children(source.map(|s| {
            div()
                .flex()
                .gap(px(S2))
                .items_center()
                .child(source_pill(Some(s), false, palette))
                .children(by.map(|b| {
                    div()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(format!("by {b}"))
                }))
        }))
        .children(evidence.iter().map(|e| div().small().child(e.to_string())))
        .children(check.map(|c| {
            div().small().text_color(rgb(palette.muted)).child(format!(
                "Read on {} as the AI's read-only session; audited.",
                c.environment
            ))
        }))
        .when(source.is_none() && check.is_none(), |d| {
            d.child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("The table no longer has this column, on the catalog last read here."),
            )
        })
}

/// Keeps the item: its field joins the table's facts.
fn keep(
    store: &mut sequelizer_store::Store,
    scope: Scope<'_>,
    item: &Item,
    kept: &Facts,
    proposal: Option<(Facts, sequelizer_store::Proposal)>,
    shape: Option<&str>,
) -> Result<(), sequelizer_store::Error> {
    let table = item.table();
    match item {
        Item::Proposed { change, .. } => {
            let Some((proposed, _)) = proposal else {
                return Ok(());
            };
            let flags: Vec<bool> = facts::changes(kept, &proposed)
                .iter()
                .map(|c| c.field == change.field)
                .collect();
            let after = facts::apply(kept, &proposed, &flags);
            let what = format!("You kept “{}”", change.field.label());
            data::keep_facts(store, scope, table, shape, &after, &what, true)?;
            // Nothing else of it waiting: the proposal goes.
            if facts::changes(&after, &proposed).is_empty() {
                store.drop_knowledge_proposal(scope, Some(table))?;
            }
        }
        Item::Suggested {
            field,
            facts: add,
            source,
            evidence,
            ..
        } => {
            let at = SystemTime::now();
            let mark = Mark::new(*source, at).with_evidence(evidence.clone());
            store.mark_facts(scope, table, &[(data::proposed(field), mark)])?;
            let after = sequelizer_context::atlas::merged(kept, add);
            let what = format!("You kept “{}”", field.label());
            data::keep_facts(store, scope, table, shape, &after, &what, false)?;
        }
        Item::Gone { column, .. } => {
            let after = facts::fields(kept)
                .into_iter()
                .filter(|(f, _)| f.column() == Some(&**column))
                .fold(kept.clone(), |facts, (f, _)| without(&facts, &f));
            let what = format!("You removed facts about {column}, no longer there");
            data::keep_facts(store, scope, table, shape, &after, &what, false)?;
        }
        Item::Failed { field, check, .. } => {
            let accepted = Check {
                ok: true,
                note: format!("Kept by you after: {}", check.note).into(),
                at: SystemTime::now(),
                ..check.clone()
            };
            store.check_facts(scope, table, &[(field.key(), accepted)])?;
        }
    }
    Ok(())
}

/// Drops the item: a proposed field leaves the proposal, a suggestion
/// isn't suggested again, a failing fact is removed.
fn drop(
    store: &mut sequelizer_store::Store,
    scope: Scope<'_>,
    item: &Item,
    kept: &Facts,
    proposal: Option<(Facts, sequelizer_store::Proposal)>,
) -> Result<(), sequelizer_store::Error> {
    let table = item.table();
    match item {
        Item::Proposed { change, .. } => {
            let Some((proposed, waiting)) = proposal else {
                return Ok(());
            };
            let flags: Vec<bool> = facts::changes(kept, &proposed)
                .iter()
                .map(|c| c.field != change.field)
                .collect();
            let rest = facts::apply(kept, &proposed, &flags);
            store.forget_marks(scope, table, &[data::proposed(&change.field)])?;
            if facts::changes(kept, &rest).is_empty() {
                store.drop_knowledge_proposal(scope, Some(table))?;
            } else {
                store.propose_knowledge(
                    scope,
                    Some(table),
                    &sequelizer_store::Proposal {
                        text: rest.to_yaml().into(),
                        ..waiting
                    },
                )?;
            }
        }
        Item::Suggested { field, source, .. } => {
            let mark = Mark::new(*source, SystemTime::now()).by("you");
            store.mark_facts(scope, table, &[(data::dropped(field), mark)])?;
        }
        Item::Gone { .. } => {}
        Item::Failed { field, .. } => {
            let after = without(kept, field);
            let what = format!("You removed “{}”: it failed its check", field.label());
            data::keep_facts(store, scope, table, None, &after, &what, false)?;
        }
    }
    Ok(())
}

/// Keep, Edit, Drop and Skip, with their keys.
fn decisions(
    keep: &'static str,
    drop: Option<&'static str>,
    palette: &Palette,
    cx: &Context<AtlasView>,
) -> Div {
    div()
        .pt(px(S2))
        .flex()
        .gap(px(S2))
        .child(
            Button::new("review-keep", keep)
                .kind(Kind::Primary)
                .keys("↩")
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.decide(Decision::Keep, cx);
                })),
        )
        .child(
            Button::new("review-edit", "Edit")
                .keys("E")
                .render(palette)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.edit_item(window, cx);
                })),
        )
        .children(drop.map(|drop| {
            Button::new("review-drop", drop)
                .keys("⌫")
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.decide(Decision::Drop, cx);
                }))
        }))
        .child(div().flex_1())
        .child(
            Button::new("review-skip", "Skip")
                .kind(Kind::Quiet)
                .keys("→")
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.decide(Decision::Skip, cx);
                })),
        )
}
