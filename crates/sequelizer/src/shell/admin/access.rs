//! This login's access (the `V_AdminNo` board): what the login Admin
//! signed in as may see and do, area by area, and what would give it the
//! rest. Nothing on Admin is greyed out without a reason: where a page
//! can't do something for this login, it says so there too, and this page
//! sets it all out at once. Admin signs in as the connection's own login,
//! never another: what it misses is given by a grant, shown here.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{Area, Level};

use super::AdminView;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;

impl AdminView {
    pub(super) fn access_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let page = div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.signed_in_card(palette, cx));
        let Some(access) = &self.access else {
            return page.into_any_element();
        };
        let rows = access
            .areas
            .iter()
            .enumerate()
            .map(|(index, area)| area_row(index, area, palette));
        page.child(
            crate::shell::table::card(palette)
                .debug_selector(|| "admin-access".to_owned())
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .flex()
                        .gap(px(S3))
                        .small()
                        .semibold()
                        .text_color(rgb(palette.muted))
                        .border_b_1()
                        .border_color(rgb(palette.border))
                        .child(div().w(px(AREA)).child("Area"))
                        .child(div().w(px(LEVEL)).child("Access"))
                        .child(div().flex_1().child("What it sees"))
                        .child(div().flex_1().child("What it would take")),
                )
                .children(rows),
        )
        .child(div().caption().text_color(rgb(palette.muted)).child(
            "Read from the server's own grants for this login when Admin signed in. \
                     The server decides what runs; Sequelizer only reads what it allows, so \
                     what this page says is what you will meet.",
        ))
        .into_any_element()
    }
}

const AREA: f32 = 180.;
const LEVEL: f32 = 72.;

/// One area: its name, how much of it, what the login sees, and the
/// statement (or who) would give it the rest. Its text wraps: these are
/// sentences to read, and a grant to copy whole.
fn area_row(index: usize, area: &Area, palette: &Palette) -> Div {
    let ink = match area.level {
        Level::Full => palette.ok,
        Level::Partly | Level::Read => palette.warning,
        Level::No => palette.danger,
    };
    div()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_start()
        .gap(px(S3))
        .when(index > 0, |d| {
            d.border_t_1().border_color(rgb(palette.line))
        })
        .child(div().w(px(AREA)).body().semibold().child(area.key.name()))
        .child(
            div().w(px(LEVEL)).child(
                div()
                    .px(px(S2))
                    .rounded(px(RADIUS))
                    .bg(rgb(palette.chip))
                    .small()
                    .semibold()
                    .text_color(rgb(ink))
                    .child(area.level.words()),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .body()
                .text_color(rgb(palette.muted))
                .child(area.sees.to_string()),
        )
        .child(
            div().flex_1().min_w_0().child(match &area.needs {
                Some(needs) => div()
                    .mono()
                    .p(px(S1))
                    .rounded(px(RADIUS))
                    .bg(rgb(palette.stripe))
                    .child(needs.to_string()),
                None => div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("Nothing more needed"),
            }),
        )
}
