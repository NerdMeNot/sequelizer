//! The Glossary and Rules (U9): the team's words, each as SQL with the
//! other words people use for it and where it came from; the rules every
//! answer follows, the test data left out, and the schemas used or left
//! out. Edited on the database's form.

use std::time::SystemTime;

use gpui::{AnyElement, Context, Div, ParentElement, Styled, div, prelude::*, px, rgb};
use sequelizer_context::atlas::Ledger;
use sequelizer_context::facts::Line;

use super::data::Ready;
use super::map::seconds;
use super::{AtlasView, Page, source_pill};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

impl AtlasView {
    /// A page's top: its title, a line under it, and Edit.
    fn top(&self, title: &'static str, line: String, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_start()
            .gap(px(S3))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child(title))
                    .child(div().tabular().text_color(rgb(palette.muted)).child(line)),
            )
            .when(self.about.is_none(), |d| {
                d.child(
                    Button::new("atlas-edit-about", "Edit")
                        .render(palette)
                        .on_click(cx.listener(|view, _, window, cx| view.edit_about(window, cx))),
                )
            })
    }

    fn page_frame(id: &'static str) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
    }

    pub(super) fn glossary_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let terms = &ready.database.terms;
        let line = match terms.len() {
            0 => "Your team's words, each as SQL: answers use them as written.".to_owned(),
            1 => "1 term · answers use it as written".to_owned(),
            n => format!("{n} terms · answers use them as written"),
        };
        let now = seconds(SystemTime::now());
        let rows = terms.iter().map(|term| {
            let key = format!("term:{}", term.name);
            let mark = ready.ledger.mark(&Ledger::database(), &key);
            let also: Vec<&str> = term.also.iter().map(Line::as_str).collect();
            div()
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_start()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .w(px(200.))
                        .flex()
                        .flex_col()
                        .child(div().semibold().child(term.name.to_string()))
                        .when(!also.is_empty(), |d| {
                            d.child(
                                div()
                                    .caption()
                                    .text_color(rgb(palette.muted))
                                    .child(format!("also {}", also.join(", "))),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().small().child(term.means.to_string()))
                        .child(div().small().children(crate::sql_text::lines(
                            &term.sql,
                            sequelizer_sql::Dialect::Postgres,
                            4,
                            palette,
                        ))),
                )
                .child(
                    div()
                        .w(px(160.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(source_pill(mark.map(|m| m.source), false, palette))
                        .children(mark.map(|m| {
                            div()
                                .caption()
                                .text_color(rgb(palette.muted))
                                .child(units::ago(now, seconds(m.at)))
                        })),
                )
        });
        Self::page_frame("atlas-glossary")
            .child(self.top("Glossary", line, palette, cx))
            .children(self.about.as_ref().map(|form| Self::about_form(form, palette, cx)))
            .when(self.about.is_none(), |d| {
                d.child(
                    div()
                        .rounded(px(RADIUS_LARGE))
                        .border_1()
                        .border_color(rgb(palette.border))
                        .bg(rgb(palette.work))
                        .pb(px(S1))
                        .child(glossary_head(palette))
                        .children(rows)
                        .when(terms.is_empty(), |d| {
                            d.child(
                                div()
                                    .px(px(S4))
                                    .py(px(S3))
                                    .border_t_1()
                                    .border_color(rgb(palette.line))
                                    .text_color(rgb(palette.muted))
                                    .child("No term yet. A measure confirmed in an answer becomes one; or add one with Edit."),
                            )
                        }),
                )
            })
            .into_any_element()
    }

    pub(super) fn rules_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let facts = &ready.database;
        let line = format!(
            "{} rules · {} test data left out · sent with every question",
            facts.rules.len(),
            facts.test_data.len()
        );
        let section = |title: &'static str| {
            div()
                .px(px(S4))
                .pt(px(S3))
                .pb(px(S1))
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child(title)
        };
        let item = |text: String| {
            div()
                .px(px(S4))
                .py(px(S1 + 2.))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(text)
        };
        let left = ready.left_out();
        let used: Vec<String> = ready
            .known
            .schemas
            .iter()
            .map(|s| {
                if left.contains(&&*s.name) {
                    format!("{} · left out of answers", s.name)
                } else {
                    format!("{} · used", s.name)
                }
            })
            .collect();
        let times = facts.time.as_ref().map(|t| match &t.reported {
            Some(r) => format!("Times are stored in {}, reported in {r}", t.stored),
            None => format!("Times are stored in {}", t.stored),
        });
        let money = facts.money.map(|(unit, currency)| match currency {
            Some(c) => format!(
                "Money is in {} of {c}, unless a column says otherwise",
                unit.key()
            ),
            None => format!("Money is in {}, unless a column says otherwise", unit.key()),
        });
        Self::page_frame("atlas-rules")
            .child(self.top("Rules", line, palette, cx))
            .children(self.about.as_ref().map(|form| Self::about_form(form, palette, cx)))
            .when(self.about.is_none(), |d| {
                d.child(
                    div()
                        .rounded(px(RADIUS_LARGE))
                        .border_1()
                        .border_color(rgb(palette.border))
                        .bg(rgb(palette.work))
                        .pb(px(S2))
                        .when(ready.known.about.is_some() && ready.known.about_facts.is_none(), |d| {
                            d.child(div().px(px(S4)).pt(px(S3)).small().text_color(rgb(palette.warning)).child(
                                "The database's text was written before knowledge became facts: questions still get it whole. Edit to fill in the fields.",
                            ))
                        })
                        .child(section("RULES EVERY ANSWER FOLLOWS"))
                        .children(facts.rules.iter().map(|r| item(r.to_string())))
                        .children(times.map(item))
                        .children(money.map(item))
                        .when(facts.rules.is_empty(), |d| {
                            d.child(div().px(px(S4)).pb(px(S2)).text_color(rgb(palette.muted)).child("No rule yet: \u{201c}Void invoices never count as revenue\u{201d} is one."))
                        })
                        .child(section("TEST DATA LEFT OUT"))
                        .children(facts.test_data.iter().map(|t| item(format!("{}: keep {} — {}", t.table, t.filter.keep, t.filter.why))))
                        .when(facts.test_data.is_empty(), |d| {
                            d.child(div().px(px(S4)).pb(px(S2)).text_color(rgb(palette.muted)).child("None said."))
                        })
                        .child(section("SCHEMAS"))
                        .children(used.into_iter().map(item))
                        .child(
                            div().px(px(S4)).pt(px(S2)).child(
                                Button::new("atlas-rules-schemas", "Change in Areas & schemas")
                                    .kind(Kind::Quiet)
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(|view, _, _, cx| view.show(Page::Areas, cx))),
                            ),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn areas_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = ready.areas.iter().map(|area| {
            let percent = ready.understanding.of(&area.tables);
            let names: Vec<&str> = area.tables.iter().take(8).map(|t| &*t.table).collect();
            let more = area.tables.len().saturating_sub(names.len());
            div()
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .w(px(160.))
                        .semibold()
                        .truncate()
                        .child(area.name.to_string()),
                )
                .child(
                    div()
                        .w(px(70.))
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(if area.left_out {
                            "left out".to_owned()
                        } else {
                            format!("{percent}%")
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .small()
                        .truncate()
                        .mono()
                        .text_color(rgb(palette.muted))
                        .child(if more > 0 {
                            format!("{} +{more}", names.join(", "))
                        } else {
                            names.join(", ")
                        }),
                )
        });
        Self::page_frame("atlas-areas")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child("Areas & schemas"))
                    .child(div().tabular().text_color(rgb(palette.muted)).child(format!(
                        "{} tables in {} areas, worked out on this Mac from the catalog's keys and names: tables around the ones most others point to.",
                        ready.known.of,
                        ready.areas.len()
                    ))),
            )
            .child(
                div()
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .pb(px(S1))
                    .child(div().px(px(S4)).pt(px(S3)).pb(px(S1)).caption().semibold().text_color(rgb(palette.muted)).child("AREAS"))
                    .children(rows),
            )
            .child(self.schemas_card(ready, palette, cx))
            .into_any_element()
    }

    pub(super) fn history_page(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let now = seconds(SystemTime::now());
        let rows = ready.versions.iter().enumerate().map(|(at, (table, k))| {
            let about = match table {
                None => "The database".to_owned(),
                Some(t) if t.table.is_empty() => format!("Schema {}", t.schema),
                Some(t) => t.to_string(),
            };
            let name = table.clone().filter(|t| !t.table.is_empty());
            div()
                .id(("atlas-version", at))
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .when(name.is_some(), |d| {
                    d.cursor_pointer().hover(|s| s.bg(rgb(palette.hover)))
                })
                .child(div().w(px(220.)).mono().small().truncate().child(about))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(k.what.to_string()),
                )
                .child(if k.by_ai {
                    source_pill(
                        Some(sequelizer_context::atlas::Source::Drafted),
                        false,
                        palette,
                    )
                } else {
                    source_pill(None, false, palette)
                })
                .child(
                    div()
                        .w(px(110.))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(units::ago(now, seconds(k.at))),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(name) = &name {
                        view.open_table(name, cx);
                    }
                }))
        });
        Self::page_frame("atlas-history")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child("History"))
                    .child(div().text_color(rgb(palette.muted)).child(
                        "Every change kept, newest first: a table's own page brings an older version back.",
                    )),
            )
            .child(
                div()
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .pb(px(S1))
                    .children(rows)
                    .when(ready.versions.is_empty(), |d| {
                        d.child(div().px(px(S4)).py(px(S3)).text_color(rgb(palette.muted)).child("Nothing kept yet."))
                    }),
            )
            .into_any_element()
    }
}

/// The Glossary's column heads.
fn glossary_head(palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .h(px(CARD_ROW - 4.))
        .flex()
        .items_center()
        .gap(px(S3))
        .caption()
        .text_color(rgb(palette.muted))
        .child(div().w(px(200.)).child("Term"))
        .child(div().flex_1().child("Means, as SQL"))
        .child(div().w(px(160.)).child("Came from"))
}
