//! Beside the rail: what is to do, done and set aside, and a query to
//! look closer at.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};

use super::{Optimise, Page};
use crate::assets::Icon;
use crate::shell::flat::{list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, S2};
use crate::theme::ty::Type as _;
use crate::ui::icon;

impl Optimise {
    pub(super) fn sections(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let database = self.place.as_ref().map_or("", |place| &*place.database);
        let named = self.place.as_ref().is_some_and(|p| p.environment.is_some());
        let heading = if named {
            format!("{database} on {}", self.here())
        } else {
            database.to_owned()
        };
        let row =
            |id: &'static str, which, said: &'static str, count: Option<usize>, page: Page| {
                let front = match (&self.page, &page) {
                    // A finding is opened from what is to do.
                    (Page::Finding(_), Page::ToDo) => true,
                    (shown, page) => shown == page,
                };
                list_row(palette)
                    .id(id)
                    .debug_selector(move || id.to_owned())
                    .cursor_pointer()
                    .when(front, |d| d.bg(rgb(palette.selection)).medium())
                    .when(!front, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                    .child(icon(which, ICON, palette.quiet_ink))
                    .child(div().flex_1().child(said))
                    .children(count.map(|count| {
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(count.to_string())
                    }))
                    // The press's own copy of where it goes.
                    .on_click(cx.listener(move |view, _, _, cx| view.show(page.clone(), cx)))
            };
        let to_do = self.found().map(|_| self.to_do().count());
        div()
            .size_full()
            .px(px(S2))
            .child(list_heading(heading, palette))
            .child(row(
                "optimise-to-do",
                Icon::Sequence,
                "To do",
                to_do,
                Page::ToDo,
            ))
            .child(row(
                "optimise-done",
                Icon::Check,
                "Done",
                Some(self.made.len()),
                Page::Done,
            ))
            .child(row(
                "optimise-aside",
                Icon::Close,
                "Set aside",
                Some(self.aside.len()),
                Page::Aside,
            ))
            .child(list_heading("Look closer", palette))
            .child(row(
                "optimise-check",
                Icon::Code,
                "Check a query",
                None,
                Page::Check,
            ))
            .into_any_element()
    }
}
