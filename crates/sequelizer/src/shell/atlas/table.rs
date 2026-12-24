//! A table in the Atlas (U6): what a row is and what to leave out, each
//! column's meaning, unit and codes, its joins and warnings, each with
//! where it came from and where it was last checked; how the table stands
//! on each environment; what answers still guess about it; its versions.
//! Edit, History and Fill in with AI are the table's knowledge view,
//! shown in place of the sheet.

use std::time::SystemTime;

use gpui::{AnyElement, Context, Div, Entity, ParentElement, Styled, div, prelude::*, px, rgb};
use sequelizer_context::Name;
use sequelizer_context::atlas::{Check, Level, Source, TableUnderstanding};
use sequelizer_context::facts::{self, Facts, Field};

use super::data::Ready;
use super::known::Stands;
use super::map::seconds;
use super::{AtlasEvent, AtlasView, Page, level_style, source_pill};
use crate::shell::table::knowledge::{KnowledgeEvent, KnowledgeView};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot};
use crate::units;

/// The table shown on its page.
pub(super) struct TablePage {
    pub(super) name: Name,
    pub(super) knowledge: Entity<KnowledgeView>,
    /// The knowledge view in place of the sheet: editing, History, a draft.
    editing: bool,
    _events: gpui::Subscription,
}

impl AtlasView {
    /// Opens `name`'s page.
    pub(in crate::shell) fn open_table(&mut self, name: &Name, cx: &mut Context<Self>) {
        let same = self.table.as_ref().is_some_and(|t| t.name == *name);
        if !same {
            let table = self
                .ready()
                .and_then(|r| r.catalog.as_ref())
                .and_then(|c| c.get(name))
                .cloned();
            // The view keeps its own copy of where facts are kept.
            let scope = self.scope.clone();
            let appearance = self.appearance;
            let owned = name.clone();
            let knowledge = cx.new(|cx| KnowledgeView::new(scope, owned, appearance, cx));
            if let Some(table) = &table {
                knowledge.update(cx, |view, cx| view.set_catalog_table(table, cx));
            }
            let events =
                cx.subscribe(
                    &knowledge,
                    |view, knowledge, event: &KnowledgeEvent, cx| match event {
                        KnowledgeEvent::Changed => view.changed(cx),
                        KnowledgeEvent::Draft => cx.emit(AtlasEvent::Draft(knowledge)),
                    },
                );
            self.table = Some(TablePage {
                name: name.clone(),
                knowledge,
                editing: false,
                _events: events,
            });
        }
        self.show(Page::Table, cx);
    }

    /// Shows the knowledge view (its form when `form`) in place of the
    /// sheet, or the sheet again.
    fn editing(&mut self, editing: bool, form: bool, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.table {
            page.editing = editing;
            if form {
                page.knowledge.update(cx, KnowledgeView::open_facts_form);
            }
        }
        cx.notify();
    }

    /// Back to the sheet while editing; else Teach, Edit facts, History
    /// and AI, and Open in Work.
    fn table_actions(&self, page: &TablePage, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let name = &page.name;
        let (schema, table) = (Box::clone(&name.schema), Box::clone(&name.table));
        if page.editing {
            Button::new("atlas-table-sheet", "Back to the sheet")
                .kind(Kind::Quiet)
                .render(palette)
                .on_click(cx.listener(|view, _, _, cx| view.editing(false, false, cx)))
                .into_any_element()
        } else {
            div()
                .flex()
                .gap(px(S2))
                .child(
                    Button::new("atlas-table-teach", "Teach me about this table")
                        .render(palette)
                        .on_click(cx.listener({
                            let name = name.clone();
                            move |view, _, _, cx| view.teach(Some(vec![name.clone()]), cx)
                        })),
                )
                .child(
                    Button::new("atlas-table-edit", "Edit facts")
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.editing(true, true, cx))),
                )
                .child(
                    Button::new(
                        "atlas-table-more",
                        if self.ai_on(cx) {
                            "History and AI"
                        } else {
                            "History"
                        },
                    )
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.editing(true, false, cx))),
                )
                .child(
                    Button::new("atlas-table-work", "Open in Work")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(AtlasEvent::OpenTable {
                                schema: Box::clone(&schema),
                                name: Box::clone(&table),
                            });
                        })),
                )
                .into_any_element()
        }
    }

    pub(super) fn table_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(page) = &self.table else {
            return Self::tables_page(ready, palette, cx);
        };
        let name = &page.name;
        let seen = ready.understanding.table(name);
        let level = seen.map_or(Level::Unknown, |s| s.level);
        let (fill, ink) = level_style(level, palette);
        let subtitle = subtitle(name, seen, ready);
        let header = div()
            .flex_none()
            .px(px(S6))
            .pt(px(S4))
            .pb(px(S3))
            .flex()
            .items_start()
            .gap(px(S3))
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
                            .items_center()
                            .gap(px(S2))
                            .child(div().mono_headline().truncate().child(name.to_string()))
                            .child(
                                div()
                                    .px(px(S2))
                                    .rounded(px(4.))
                                    .bg(fill)
                                    .text_color(ink)
                                    .caption()
                                    .semibold()
                                    .child(level.words()),
                            ),
                    )
                    .child(
                        div()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(subtitle),
                    ),
            )
            .child(self.table_actions(page, palette, cx));
        let body = if page.editing {
            div()
                .flex_1()
                .min_h_0()
                .child(page.knowledge.clone())
                .into_any_element()
        } else {
            div()
                .id("atlas-table")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(S6))
                .pb(px(S6))
                .flex()
                .items_start()
                .gap(px(S4))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(S4))
                        .child(sheet(name, ready, palette))
                        .child(columns(name, ready, palette)),
                )
                .child(
                    div()
                        .w(px(300.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(S4))
                        .child(guessing(name, ready, palette))
                        .child(environments(name, ready, palette))
                        .child(history(name, ready, palette)),
                )
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

fn card(title: &'static str, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(
            div()
                .px(px(S3))
                .pt(px(S3))
                .pb(px(S1))
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child(title),
        )
}

/// Where a field came from and its newest check.
fn provenance<'r>(
    ready: &'r Ready,
    table: &Name,
    field: &Field,
) -> (Option<Source>, Option<&'r Check>) {
    let key = field.key();
    let mark = ready.ledger.mark(table, &key);
    let check = ready.ledger.checks(table, &key).iter().max_by_key(|c| c.at);
    (mark.map(|m| m.source), check)
}

fn checked_words(check: Option<&Check>, now: u64) -> String {
    match check {
        Some(c) if c.ok => format!("✓ {} · {}", c.environment, units::ago(now, seconds(c.at))),
        Some(c) => format!("✗ {} · {}", c.environment, c.note),
        None => "Not checked".to_owned(),
    }
}

/// One fact on a line: what, its words, where it came from, its check.
fn fact_row(
    label: String,
    words: String,
    source: Option<Source>,
    check: Option<&Check>,
    now: u64,
    palette: &Palette,
) -> Div {
    let failed = check.is_some_and(|c| !c.ok);
    div()
        .px(px(S3))
        .py(px(S1 + 2.))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(140.))
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(words))
        .child(source_pill(source, check.is_some_and(|c| c.ok), palette))
        .child(
            div()
                .w(px(150.))
                .flex_none()
                .caption()
                .truncate()
                .text_color(rgb(if failed {
                    palette.danger
                } else {
                    palette.muted
                }))
                .child(checked_words(check, now)),
        )
}

/// The table's own facts: what a row is, what to leave out, joins and
/// warnings.
fn sheet(name: &Name, ready: &Ready, palette: &Palette) -> Div {
    let now = seconds(SystemTime::now());
    let empty = Facts::default();
    let facts = ready.facts(name).unwrap_or(&empty);
    let rows: Vec<Div> = facts::fields(facts)
        .into_iter()
        .filter(|(f, _)| f.column().is_none())
        .map(|(field, words)| {
            let (source, check) = provenance(ready, name, &field);
            fact_row(field.label(), words, source, check, now, palette)
        })
        .collect();
    let none = rows.is_empty();
    card("THE TABLE", palette)
        .children(rows)
        .when(none, |d| {
            d.child(
                div()
                    .px(px(S3))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .text_color(rgb(palette.muted))
                    .child(
                        "Nothing said yet about what a row is, what to leave out, or how it joins.",
                    ),
            )
        })
        .child(div().h(px(S1)))
}

/// Every column: what it means, its unit and codes, where that came from
/// and when it was last checked; what isn't known in amber.
fn columns(name: &Name, ready: &Ready, palette: &Palette) -> Div {
    let now = seconds(SystemTime::now());
    let empty = Facts::default();
    let facts = ready.facts(name).unwrap_or(&empty);
    let Some(table) = ready.catalog.as_ref().and_then(|c| c.get(name)) else {
        return card("COLUMNS", palette);
    };
    let fields = facts::fields(facts);
    let rows = table.columns.iter().map(|column| {
        let mine: Vec<&(Field, String)> = fields
            .iter()
            .filter(|(f, _)| f.column() == Some(&*column.name))
            .collect();
        let means = mine
            .iter()
            .find(|(f, _)| matches!(f, Field::Means(_)))
            .map(|(_, w)| w.clone());
        let codes = mine
            .iter()
            .filter(|(f, _)| matches!(f, Field::Code(..)))
            .count();
        let unit = unit_line(facts, &column.name, codes);
        let first = mine.first().map(|(f, _)| f);
        let (source, _) = first.map_or((None, None), |f| provenance(ready, name, f));
        let check = mine
            .iter()
            .flat_map(|(f, _)| ready.ledger.checks(name, &f.key()))
            .max_by_key(|c| c.at);
        let known = !mine.is_empty();
        // A key needs no words: its name and the catalog say it.
        let key = table
            .references
            .iter()
            .find(|r| r.columns.contains(&column.name))
            .map(|r| format!("Reaches {}", r.target))
            .or_else(|| (&*column.name == "id").then(|| "The row's key".to_owned()));
        div()
            .px(px(S3))
            .py(px(S1 + 1.))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .mono()
                    .small()
                    .truncate()
                    .child(column.name.to_string()),
            )
            .child(div().flex_1().min_w_0().small().truncate().map(|d| {
                match (&means, &key) {
                    (Some(m), _) => d.child(m.clone()),
                    (None, Some(key)) => d.text_color(rgb(palette.muted)).child(key.clone()),
                    (None, None) if known => d.text_color(rgb(palette.muted)).child("—"),
                    (None, None) => d
                        .italic()
                        .text_color(rgb(palette.warning))
                        .child("Not known yet"),
                }
            }))
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .small()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(unit.unwrap_or_default()),
            )
            .child(div().w(px(70.)).flex_none().when(known, |d| {
                d.child(source_pill(source, check.is_some_and(|c| c.ok), palette))
            }))
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .caption()
                    .truncate()
                    .text_color(rgb(if check.is_some_and(|c| !c.ok) {
                        palette.danger
                    } else {
                        palette.muted
                    }))
                    .child(if known {
                        checked_words(check, now)
                    } else {
                        String::new()
                    }),
            )
    });
    card("COLUMNS", palette)
        .child(columns_head(palette))
        .children(rows)
        .child(div().h(px(S1)))
}

/// What answers would still have to guess about it.
fn guessing(name: &Name, ready: &Ready, palette: &Palette) -> Div {
    let gaps = ready
        .understanding
        .table(name)
        .map_or_default(|t| t.gaps.as_slice());
    let guesses = ready
        .guesses
        .iter()
        .filter(|g| g.table.as_ref() == Some(name));
    card("STILL GUESSING", palette).child(
        div()
            .px(px(S3))
            .pb(px(S3))
            .flex()
            .flex_col()
            .gap(px(S1))
            .children(guesses.map(|g| {
                div()
                    .small()
                    .child(format!("{} · assumed {}×", g.subject, g.times))
            }))
            .children(gaps.iter().take(6).map(|need| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .small()
                    .child(dot(palette.warning, 6.))
                    .child(need.needed.words())
            }))
            .when(gaps.is_empty(), |d| {
                d.child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("Nothing: every column answers need is described."),
                )
            }),
    )
}

/// How the facts stand on each environment's columns.
fn environments(name: &Name, ready: &Ready, palette: &Palette) -> Div {
    let known = ready.known.tables.iter().find(|k| k.table == *name);
    let rows = ready.compared.iter().enumerate().filter_map(|(at, &i)| {
        let member = ready.members.get(i)?;
        let env = &member.saved.environment;
        let stands = known.and_then(|k| k.stands.get(at));
        let (text, color) = match (stands, member.catalog.as_ref()) {
            (_, None) => ("Not opened on this Mac".to_owned(), palette.muted),
            (Some(Stands::Matches), _) => ("Matches the facts".to_owned(), palette.muted),
            (Some(Stands::Differs(change)), _) => (change.clone(), palette.warning),
            (Some(Stands::Unknown) | None, Some(c)) if c.get(name).is_some() => {
                ("Has the table".to_owned(), palette.muted)
            }
            (Some(Stands::Missing | Stands::Unknown) | None, Some(_)) => {
                ("No such table".to_owned(), palette.muted)
            }
        };
        Some(
            div()
                .px(px(S3))
                .py(px(S1))
                .flex()
                .items_center()
                .gap(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(dot(palette.hue(env.hue), 7.))
                .child(
                    div()
                        .w(px(90.))
                        .small()
                        .semibold()
                        .truncate()
                        .child(env.name.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .small()
                        .truncate()
                        .text_color(rgb(color))
                        .child(text),
                ),
        )
    });
    let none = ready.compared.is_empty();
    card("ON EACH ENVIRONMENT", palette)
        .children(rows)
        .when(none, |d| {
            d.child(
                div()
                    .px(px(S3))
                    .pb(px(S3))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("This connection isn't saved as one of a database's environments."),
            )
        })
        .child(div().h(px(S1)))
}

/// Its newest versions.
fn history(name: &Name, ready: &Ready, palette: &Palette) -> Div {
    let now = seconds(SystemTime::now());
    let versions = ready
        .versions
        .iter()
        .filter(|(t, _)| t.as_ref() == Some(name))
        .take(5);
    let none = ready.versions.iter().all(|(t, _)| t.as_ref() != Some(name));
    card("HISTORY", palette)
        .when(none, |d| {
            d.child(
                div()
                    .px(px(S3))
                    .pb(px(S3))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Nothing kept yet."),
            )
        })
        .children(versions.map(|(_, k)| {
            div()
                .px(px(S3))
                .py(px(S1))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(div().small().truncate().child(k.what.to_string()))
                .child(
                    div()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(units::ago(now, seconds(k.at))),
                )
        }))
        .child(div().h(px(S1)))
}

/// Its area, how well it is understood and how many rows, in a line.
fn subtitle(name: &Name, seen: Option<&TableUnderstanding>, ready: &Ready) -> String {
    let area = ready.area_of(name).map(|a| a.name.to_string());
    let rows = ready
        .catalog
        .as_ref()
        .and_then(|c| c.get(name))
        .and_then(|t| t.row_estimate)
        .map(|n| format!("about {} rows", units::approx_rows(n)));
    [
        area.map(|a| format!("{a} area")),
        seen.map(|s| format!("{}% understood", s.percent)),
        seen.map(|s| format!("{} of {} columns known", s.known.0, s.known.1)),
        rows,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// The columns card's heads.
fn columns_head(palette: &Palette) -> Div {
    div()
        .px(px(S3))
        .h(px(CARD_ROW - 8.))
        .flex()
        .items_center()
        .gap(px(S3))
        .caption()
        .text_color(rgb(palette.muted))
        .child(div().w(px(150.)).flex_none().child("Column"))
        .child(div().flex_1().child("Means"))
        .child(div().w(px(150.)).flex_none().child("Unit · codes"))
        .child(div().w(px(70.)).flex_none().child("Came from"))
        .child(div().w(px(130.)).flex_none().child("Last checked"))
}

/// A column's unit, currency, time zone, codes and flags, in a line.
fn unit_line(facts: &Facts, column: &str, codes: usize) -> Option<String> {
    facts.column(column).and_then(|c| {
        let parts: Vec<String> = [
            c.unit.map(|u| u.key().to_owned()),
            c.currency.as_ref().map(|c| c.as_str().to_owned()),
            c.time.as_ref().map(|t| t.stored.as_str().to_owned()),
            (codes > 0).then(|| format!("{codes} codes")),
            c.personal.then(|| "personal".to_owned()),
            c.avoid.then(|| "don't use".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    })
}
