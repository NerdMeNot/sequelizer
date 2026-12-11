//! This login's access (the `V_AdminNo` board): what the login Admin
//! signed in as may see and do, area by area, and what would give it the
//! rest. Nothing on Admin is greyed out without a reason: where a page
//! can't do something for this login, it says so there too, and this page
//! sets it all out at once, with a way to sign Admin in as another login.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_engine::admin::{Area, Level};

use super::sessions::PAD;
use super::{AdminView, Page};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;

impl AdminView {
    /// Admin's pages, as tabs under the header: the page keeps the whole
    /// width for its tables. The access tab carries a mark while anything
    /// is closed to this login.
    pub(super) fn page_tabs(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let limited = self
            .access
            .as_ref()
            .is_some_and(sequelizer_engine::admin::Access::limited);
        let item = |page: Page, text: &'static str, mark: bool| {
            let on = self.page == page;
            div()
                .id(SharedString::from(format!("admin-page-{text}")))
                .h(px(32.))
                .flex()
                .items_center()
                .gap(px(S2))
                .border_b_2()
                .cursor_pointer()
                .body()
                .when(on, |d| {
                    d.border_color(rgb(palette.accent))
                        .semibold()
                        .text_color(rgb(palette.work_text))
                })
                .when(!on, |d| {
                    d.border_color(gpui::transparent_black())
                        .text_color(rgb(palette.muted))
                        .hover(|s| s.text_color(rgb(palette.work_text)))
                })
                .child(text)
                .children(mark.then(|| crate::ui::dot(palette.warning, 6.)))
                .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
        };
        div()
            .flex_none()
            .px(px(PAD))
            .mb(px(S4))
            .flex()
            .gap(px(S6))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(item(Page::Overview, "Overview", false))
            .child(item(Page::Health, "Health", false))
            .child(item(Page::Sessions, "Sessions and locks", false))
            .child(item(Page::Maintenance, "Maintenance", false))
            .child(item(Page::Settings, "Server settings", false))
            .child(item(Page::Roles, "Roles and access", false))
            .child(item(Page::Access, "This login's access", limited))
    }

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
