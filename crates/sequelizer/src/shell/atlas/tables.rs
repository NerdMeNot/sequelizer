//! Tables: every table of the catalog with how well it is understood,
//! how many of its columns are known, and what waits for review on it.
//! Pressed, a table opens on its page.

use gpui::{AnyElement, Context, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};
use sequelizer_context::atlas::{Level, TableUnderstanding};

use super::data::Ready;
use super::{AtlasView, level_style, tint};
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;

/// The bar's width.
const BAR: f32 = 120.;

impl AtlasView {
    pub(super) fn tables_page(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let mut tables: Vec<_> = ready.understanding.tables.iter().collect();
        // Weakest first, the most used of them before the rest.
        tables.sort_by_key(|t| (t.percent, std::cmp::Reverse(t.weight)));
        let rows = tables.into_iter().enumerate().map(|(at, t)| {
            let (fill, _) = level_style(t.level, palette);
            let waiting = ready.review.iter().filter(|i| *i.table() == t.name).count();
            let area = ready
                .area_of(&t.name)
                .map_or_default(|a| a.name.to_string());
            let name = t.name.clone();
            div()
                .id(SharedString::from(format!("atlas-table-{at}")))
                .px(px(S4))
                .h(px(CARD_ROW - 4.))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mono()
                        .small()
                        .truncate()
                        .child(t.name.to_string()),
                )
                .child(
                    div()
                        .w(px(140.))
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(area),
                )
                .child(understood(t, fill, palette))
                .child(
                    div()
                        .w(px(110.))
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(format!("{} of {}", t.known.0, t.known.1)),
                )
                .child(
                    div()
                        .w(px(80.))
                        .small()
                        .tabular()
                        .text_color(rgb(if waiting > 0 {
                            palette.accent
                        } else {
                            palette.muted
                        }))
                        .child(if waiting > 0 {
                            waiting.to_string()
                        } else {
                            String::new()
                        }),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.open_table(&name, cx)))
        });
        div()
            .id("atlas-tables")
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().child("Tables"))
                    .child(div().tabular().text_color(rgb(palette.muted)).child(format!(
                        "{} tables, least understood first, the most used of them before the rest",
                        ready.understanding.tables.len()
                    ))),
            )
            .child(
                div()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .pb(px(S1))
                    .child(head(palette))
                    .children(rows),
            )
            .into_any_element()
    }
}

/// The list's column heads.
fn head(palette: &Palette) -> gpui::Div {
    div()
        .px(px(S4))
        .h(px(CARD_ROW - 4.))
        .flex()
        .items_center()
        .gap(px(S3))
        .caption()
        .text_color(rgb(palette.muted))
        .child(div().flex_1().child("Table"))
        .child(div().w(px(140.)).child("Area"))
        .child(div().w(px(BAR + 50.)).child("Understood"))
        .child(div().w(px(110.)).child("Columns known"))
        .child(div().w(px(80.)).child("To review"))
}

/// How well a table is understood: a bar and its share.
fn understood(t: &TableUnderstanding, fill: gpui::Hsla, palette: &Palette) -> gpui::Div {
    let share = f32::from(t.percent) / 100.;
    div()
        .w(px(BAR + 50.))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(
            div()
                .w(px(BAR))
                .h(px(6.))
                .rounded(px(3.))
                .bg(tint(palette.muted, 0.12))
                .child(div().h_full().rounded(px(3.)).w(px(BAR * share)).bg(fill)),
        )
        .child(
            div()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(if t.level == Level::Unknown && t.percent == 0 {
                    "—".to_owned()
                } else {
                    format!("{}%", t.percent)
                }),
        )
}
