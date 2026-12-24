//! The Atlas's list beside the rail, where Work shows the explorer: its
//! pages, each with what waits there, and how much of the database is
//! understood. The list reads nothing itself.

use gpui::{Context, Div, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};

use super::{AtlasView, Page};
use crate::theme::Palette;
use crate::theme::size::{LIST, S1, S2, S3};
use crate::theme::ty::Type as _;

/// A row's height: the explorer's rhythm.
const ROW: f32 = 30.;

/// Every page the list shows, in its order.
const PAGES: [(Page, &str); 8] = [
    (Page::Map, "Map"),
    (Page::Review, "To review"),
    (Page::Glossary, "Glossary"),
    (Page::Rules, "Rules"),
    (Page::Areas, "Areas & schemas"),
    (Page::Tables, "Tables"),
    (Page::Try, "Try a question"),
    (Page::History, "History"),
];

impl AtlasView {
    pub(super) fn nav(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let ready = self.ready();
        let ai = self.ai_on(cx);
        let pages = PAGES.iter().filter(|(page, _)| ai || *page != Page::Try);
        let rows = pages.map(|&(page, name)| {
            // A table's page belongs to Tables; Teach me and a build to the Map.
            let on = self.page == page
                || (page == Page::Tables && self.page == Page::Table)
                || (page == Page::Map && matches!(self.page, Page::Interview | Page::Build));
            let count = ready.and_then(|r| match page {
                Page::Review => Some(r.review.len()).filter(|n| *n > 0),
                Page::Glossary => Some(r.database.terms.len()).filter(|n| *n > 0),
                Page::Rules => Some(r.database.rules.len()).filter(|n| *n > 0),
                Page::Tables => r.catalog.as_ref().map(|c| c.len()),
                _ => None,
            });
            div()
                .id(SharedString::from(format!("atlas-nav-{name}")))
                .debug_selector(move || format!("atlas-nav-{name}"))
                .h(px(ROW))
                .mx(px(S2))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(S2))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(rgb(palette.tree_text))
                .when(on, |d| d.bg(rgb(palette.chip)).semibold())
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .children(count.map(|n| {
                    let loud = page == Page::Review;
                    div()
                        .caption()
                        .tabular()
                        .text_color(rgb(if loud { palette.accent } else { palette.muted }))
                        .when(loud, crate::theme::ty::Type::semibold)
                        .child(n.to_string())
                }))
                .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
        });
        let understood = ready
            .filter(|r| r.catalog.is_some())
            .map(|r| format!("{}% understood", r.understanding.percent));
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.border))
            .body()
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .pt(px(S3))
                    .pb(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .truncate()
                    .child(format!("ATLAS · {}", self.place.database)),
            )
            .child(div().flex().flex_col().gap(px(1.)).children(rows))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .py(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .children(understood.map(|u| {
                        div()
                            .semibold()
                            .tabular()
                            .text_color(rgb(palette.tree_text))
                            .child(u)
                    }))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("One for every environment of this database, kept on this Mac."),
                    ),
            )
    }
}
