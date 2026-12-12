//! A table's facts as people read them (K2), each section a list of
//! fields, a fact that names a column the table lost marked ▲ (K4); and
//! two versions' differences a field at a time, each kept or undone on
//! its own (K3) or set against today's (K5).

use gpui::{Context, Div, ParentElement as _, Styled as _, div, prelude::*, px, rgb};
use sequelizer_context::facts::{ColumnFacts, Facts, FieldChange};

use super::{KnowledgeView, card};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, badge};

/// A section's title over its rows.
fn head(title: &'static str, hint: String, palette: &Palette, first: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .px(px(S4))
        .pt(px(S3))
        .pb(px(S1))
        .when(!first, |d| d.border_t_1().border_color(rgb(palette.line)))
        .child(div().semibold().child(title))
        .child(div().small().text_color(rgb(palette.muted)).child(hint))
}

/// A label and its value on one row.
fn pair(label: &'static str, value: Div, palette: &Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(S3))
        .px(px(S4))
        .py(px(S1))
        .child(
            div()
                .w(px(140.))
                .flex_none()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// A row about something the table no longer has: tinted, with ▲.
fn gone_row(row: Div, gone: bool, palette: &Palette) -> Div {
    row.when(gone, |d| d.bg(rgb(palette.pending)))
}

fn unit_words(column: &ColumnFacts) -> String {
    let unit = match (column.unit, column.currency) {
        (Some(unit), Some(currency)) if unit.is_money() => format!("{} · {currency}", unit.key()),
        (Some(unit), _) => unit.key().to_owned(),
        (None, Some(currency)) => currency.to_string(),
        (None, None) => String::new(),
    };
    let time = column.time.as_ref().map(|t| match &t.reported {
        Some(reported) => format!("{} · reported {reported}", t.stored),
        None => t.stored.to_string(),
    });
    [Some(unit).filter(|u| !u.is_empty()), time]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

impl KnowledgeView {
    /// The facts, section by section; ▲ marks those about a column gone.
    pub(super) fn sheet(&self, facts: &Facts, palette: &Palette) -> Div {
        let gone = self
            .table
            .as_ref()
            .map_or_default(|table| facts.gone_columns(table));
        let is_gone = |name: &str| gone.iter().any(|g| &**g == name);
        let table_rows = Self::table_rows(facts, palette);
        let first = table_rows.is_empty();
        div()
            .flex()
            .flex_col()
            .pb(px(S2))
            .when(!first, |d| {
                d.child(head("The table", String::new(), palette, true))
                    .children(table_rows)
            })
            .child(self.columns_section(facts, &is_gone, palette, first))
            .when(!facts.watch.is_empty(), |d| {
                d.child(head(
                    "Watch out for",
                    "one line each, tied to columns".to_owned(),
                    palette,
                    false,
                ))
                .children(facts.watch.iter().map(|w| {
                    let stale = w.columns.iter().any(|c| is_gone(c));
                    gone_row(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(S3))
                            .px(px(S4))
                            .py(px(S1))
                            .child(
                                div()
                                    .w(px(16.))
                                    .flex_none()
                                    .text_color(rgb(palette.warning))
                                    .child(if stale { "▲" } else { "" }),
                            )
                            .child(
                                div()
                                    .w(px(124.))
                                    .flex_none()
                                    .child(badge(w.kind.words(), palette.muted)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .mono()
                                            .small()
                                            .text_color(rgb(palette.muted))
                                            .child(w.columns.join(", ")),
                                    )
                                    .child(w.line.to_string()),
                            ),
                        stale,
                        palette,
                    )
                }))
            })
            .when(!facts.joins.is_empty(), |d| {
                d.child(head(
                    "Joins",
                    "the catalog doesn't declare these".to_owned(),
                    palette,
                    false,
                ))
                .children(facts.joins.iter().map(|j| {
                    let stale = is_gone(&j.column);
                    gone_row(
                        div()
                            .px(px(S4))
                            .py(px(S1))
                            .flex()
                            .gap(px(S2))
                            .child(div().mono().small().child(format!(
                                "{}.{} = {}.{}",
                                self.name.table, j.column, j.to, j.to_column
                            )))
                            .children(j.note.as_ref().map(|n| {
                                div()
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child(n.to_string())
                            })),
                        stale,
                        palette,
                    )
                }))
            })
    }

    fn table_rows(facts: &Facts, palette: &Palette) -> Vec<Div> {
        let mut rows = Vec::new();
        if let Some(row) = &facts.row {
            rows.push(pair("What a row is", div().child(row.to_string()), palette));
        }
        if !facts.per.is_empty() {
            rows.push(pair(
                "One row per",
                div().mono().small().child(facts.per.join(", ")),
                palette,
            ));
        }
        if let Some(instead) = &facts.deprecated {
            rows.push(pair(
                "In use",
                div()
                    .text_color(rgb(palette.warning))
                    .child(instead.as_ref().map_or_else(
                        || "No longer used".to_owned(),
                        |i| format!("No longer used: {i}"),
                    )),
                palette,
            ));
        }
        for filter in &facts.leave_out {
            rows.push(pair(
                "Leave out",
                div()
                    .flex()
                    .gap(px(S2))
                    .child(div().mono().small().child(format!("keep {}", filter.keep)))
                    .child(
                        div()
                            .text_color(rgb(palette.muted))
                            .child(format!("· {}", filter.why)),
                    ),
                palette,
            ));
        }
        rows
    }

    fn columns_section(
        &self,
        facts: &Facts,
        is_gone: &dyn Fn(&str) -> bool,
        palette: &Palette,
        first: bool,
    ) -> Div {
        let described: Vec<&ColumnFacts> = facts.columns.iter().filter(|c| !c.is_empty()).collect();
        let total = self.table.as_ref().map_or(0, |t| t.columns.len());
        let type_of = |name: &str| {
            self.table
                .as_ref()
                .and_then(|t| t.columns.iter().find(|c| &*c.name == name))
                .map(|c| c.type_name.to_string())
        };
        let undescribed = self
            .table
            .as_ref()
            .map_or_default(|table| facts.undescribed(table));
        div()
            .flex()
            .flex_col()
            .child(head(
                "Columns",
                // Of today's columns: facts on a gone one don't count.
                format!(
                    "{} of {total} described",
                    total.saturating_sub(undescribed.len())
                ),
                palette,
                first,
            ))
            .children(described.into_iter().map(|c| {
                let stale = is_gone(&c.name);
                let codes = c
                    .codes
                    .iter()
                    .map(|code| format!("{} = {}", code.value, code.means))
                    .collect::<Vec<_>>()
                    .join(" · ");
                gone_row(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(S3))
                        .px(px(S4))
                        .py(px(S1 + 2.))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .child(
                            div()
                                .w(px(16.))
                                .flex_none()
                                .text_color(rgb(palette.warning))
                                .child(if stale { "▲" } else { "" }),
                        )
                        .child(
                            div()
                                .w(px(140.))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .child(div().mono().small().child(c.name.to_string()))
                                .child(
                                    div().mono().caption().text_color(rgb(palette.muted)).child(
                                        type_of(&c.name)
                                            .unwrap_or_else(|| "gone from the table".to_owned()),
                                    ),
                                ),
                        )
                        .child(meaning_cell(c, &codes, palette))
                        .child(
                            div()
                                .w(px(170.))
                                .flex_none()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child(unit_words(c)),
                        ),
                    stale,
                    palette,
                )
            }))
            .when(!undescribed.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!(
                            "Not described: {}. They go by name and type.",
                            undescribed.join(", ")
                        )),
                )
            })
    }

    /// Two versions' differences, a field at a time: what is said before
    /// struck through, what is said after in green. With `kept`, each
    /// change carries its own Keep or Undo.
    pub(super) fn changes_card(
        changes: &[FieldChange],
        kept: Option<&[bool]>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        card(palette)
            .p(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1))
            .when(changes.is_empty(), |d| {
                d.child(
                    div()
                        .p(px(S2))
                        .text_color(rgb(palette.muted))
                        .child("No field differs."),
                )
            })
            .children(changes.iter().enumerate().map(|(at, change)| {
                let undone = kept.is_some_and(|kept| !kept.get(at).copied().unwrap_or(true));
                let side = |text: &str, added: bool| {
                    let shows = added != undone;
                    div()
                        .px(px(S2))
                        .py(px(2.))
                        .rounded(px(RADIUS))
                        .bg(rgb(if added {
                            palette.added
                        } else {
                            palette.removed
                        }))
                        .flex()
                        .gap(px(S2))
                        .child(
                            div()
                                .flex_none()
                                .w(px(12.))
                                .mono()
                                .text_color(rgb(if added { palette.ok } else { palette.danger }))
                                .child(if added { "+" } else { "−" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(!shows, |d| d.line_through().text_color(rgb(palette.muted)))
                                // The change's own copy of the words, to draw.
                                .child(text.to_owned()),
                        )
                };
                div()
                    .p(px(S2))
                    .rounded(px(RADIUS))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(undone, |d| d.opacity(0.6))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .small()
                                    .semibold()
                                    .child(change.field.label()),
                            )
                            .children(kept.map(|_| {
                                Button::new(
                                    ("knowledge-toggle", at),
                                    if undone { "Keep this" } else { "Undo this" },
                                )
                                .kind(Kind::Quiet)
                                .small()
                                .render(palette)
                                .on_click(cx.listener(move |view, _, _, cx| view.toggle(at, cx)))
                            })),
                    )
                    .children(change.before.as_deref().map(|before| side(before, false)))
                    .children(change.after.as_deref().map(|after| side(after, true)))
            }))
    }
}

/// The column a rename moved `gone`'s facts to: when the table lost
/// exactly that one column and gained exactly one, the one it gained.
pub(super) fn renamed_to<'c>(
    gone: &[Box<str>],
    dropped: &[Box<str>],
    added: &'c [Box<str>],
) -> Option<(Box<str>, &'c str)> {
    match (gone, dropped, added) {
        ([from], [dropped], [to]) if from == dropped => Some((from.clone(), to)),
        _ => None,
    }
}

/// A column's meaning, its badges, and its codes on a line under them.
fn meaning_cell(c: &ColumnFacts, codes: &str, palette: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(c.means.as_ref().map(|m| div().child(m.to_string())))
                .when(c.personal, |d| d.child(badge("personal", palette.danger)))
                .when(c.avoid, |d| d.child(badge("don't use", palette.warning))),
        )
        .when(!codes.is_empty(), |d| {
            d.child(
                div()
                    .small()
                    .mono()
                    .text_color(rgb(palette.muted))
                    // The element owns what it draws.
                    .child(codes.to_owned()),
            )
        })
}
