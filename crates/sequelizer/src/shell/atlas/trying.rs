//! Try a question (U8): which tables a question would pick, drawn on the
//! map of areas (numbered in the order they'd go; a neighbour reached by a
//! key dashed), why each, which of their facts would go, what is left
//! out, and how much of the budget they take. Worked out on this Mac;
//! nothing is sent.

use gpui::{
    AnyElement, Context, Div, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
};
use sequelizer_context::{Budget, Name, Pick};

use super::data::Ready;
use super::{AtlasView, tint};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_SMALL, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;

/// A tile, larger than the Map's: it holds a number.
const TILE: f32 = 22.;
/// The budget bar's width.
const BUDGET: f32 = 320.;

impl AtlasView {
    /// The tables the question in the box would pick.
    fn picked(&self, ready: &Ready, cx: &Context<Self>) -> Vec<Pick> {
        let question = self.trying.read(cx).text().trim();
        let described: Vec<(&Name, &str)> = ready
            .known
            .tables
            .iter()
            .filter(|k| !k.words.is_empty())
            .map(|k| (&k.table, k.words.as_str()))
            .collect();
        match (&ready.catalog, question.is_empty()) {
            (Some(catalog), false) => {
                sequelizer_context::picks(catalog, question, Budget::default(), &described)
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn try_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picks = self.picked(ready, cx);
        let sent = picks.iter().filter(|p| p.sent).count();
        let left: usize = ready
            .areas
            .iter()
            .filter(|a| a.left_out)
            .map(|a| a.tables.len())
            .sum();
        let share = if picks.is_empty() {
            0.
        } else {
            f32::from(u16::try_from(sent).unwrap_or(u16::MAX))
                / f32::from(u16::try_from(picks.len()).unwrap_or(u16::MAX)).max(1.)
        };
        let budget = Budget::default();
        div()
            .id("atlas-try")
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child("Try a question"))
                    .child(div().text_color(rgb(palette.muted)).child(
                        "Which tables and facts would go with it, and why. Nothing is sent: it runs on this Mac.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(S6))
                    .child(
                        div()
                            .w(px(440.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(S3))
                            .child(div().flex().flex_wrap().gap(px(S3)).children(
                                ready.areas.iter().enumerate().map(|(at, area)| {
                                    area_box(at, area, &picks, palette, cx)
                                }),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(S1))
                                    .child(
                                        div()
                                            .small()
                                            .tabular()
                                            .text_color(rgb(palette.muted))
                                            .child(format!(
                                                "{sent} of {} tables fit the {} token budget · {left} tables left out of answers",
                                                picks.len(),
                                                crate::units::grouped(u64::try_from(budget.tokens).unwrap_or(0)),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .w(px(BUDGET))
                                            .h(px(6.))
                                            .rounded(px(3.))
                                            .bg(tint(palette.muted, 0.12))
                                            .child(div().h_full().rounded(px(3.)).w(px(BUDGET * share)).bg(rgb(palette.accent))),
                                    ),
                            ),
                    )
                    .child(div().flex_1().min_w_0().child(self.try_card(ready, palette, cx))),
            )
            .into_any_element()
    }
}

/// An area with its tables, the picked ones numbered.
fn area_box(
    at: usize,
    area: &sequelizer_context::atlas::Area,
    picks: &[Pick],
    palette: &Palette,
    cx: &Context<AtlasView>,
) -> Div {
    let tiles = area.tables.iter().enumerate().map(|(i, name)| {
        let picked = picks.iter().position(|p| p.name == *name);
        let pick = picked.and_then(|p| picks.get(p));
        let name = name.clone();
        div()
            .id(SharedString::from(format!("try-tile-{at}-{i}")))
            .size(px(TILE))
            .rounded(px(RADIUS_SMALL))
            .flex()
            .items_center()
            .justify_center()
            .caption()
            .semibold()
            .cursor_pointer()
            .map(|d| match pick {
                Some(p) if p.points > 0 && p.sent => d
                    .bg(rgb(palette.accent))
                    .text_color(rgb(palette.on_accent))
                    .child((picked.unwrap_or(0) + 1).to_string()),
                Some(_) => d
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(palette.accent))
                    .text_color(rgb(palette.accent))
                    .child((picked.unwrap_or(0) + 1).to_string()),
                None if area.left_out => d
                    .border_1()
                    .border_dashed()
                    .border_color(tint(palette.muted, 0.4)),
                None => d.bg(tint(palette.muted, 0.10)),
            })
            .on_click(cx.listener(move |view, _, _, cx| view.open_table(&name, cx)))
    });
    let any = area
        .tables
        .iter()
        .any(|t| picks.iter().any(|p| p.name == *t));
    div()
        .w(px(210.))
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(if any { palette.accent } else { palette.border }))
        .bg(rgb(palette.work))
        .when(!any, |d| d.opacity(0.75))
        .child(
            div()
                .flex()
                .justify_between()
                .child(
                    div()
                        .small()
                        .semibold()
                        .truncate()
                        .child(area.name.to_string()),
                )
                .when(area.left_out, |d| {
                    d.child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("left out"),
                    )
                }),
        )
        .child(div().flex().flex_wrap().gap(px(S1)).children(tiles))
}
