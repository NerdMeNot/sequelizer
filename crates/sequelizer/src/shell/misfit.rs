//! "This doesn't look like orders": a connection added as another
//! environment of a database, whose tables are mostly not the same. What
//! is known about the one would be used for the other, so a person is
//! asked, over the whole window and once: keep it separate, or it is the
//! same after all.

use std::sync::Arc;

use gpui::{
    Context, Div, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    div, prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_engine::Hue;
use sequelizer_store::{SavedConnection, Side};

use super::Shell;
use crate::connect::Ask;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_LARGE, S1, S2, S3, S4, TITLE_BAR};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, environment_pill};
use crate::units;

/// The page's column.
const WIDTH: f32 = 640.;

impl Shell {
    /// Asks the store whether this window's database is really the one it
    /// was added to, from the catalog just read.
    pub(super) fn look_for_misfit(&self, catalog: &Arc<Catalog>, cx: &Context<Self>) {
        let (Some(saved), Some(local)) = (self.on_its_own(), cx.try_global::<Local>()) else {
            return;
        };
        let id = saved.id;
        // The store's thread holds its own handle to the shared catalog.
        let catalog = Arc::clone(catalog);
        let asking = local.ask(move |store| store.misfit(id, &catalog));
        cx.spawn(async move |shell, cx| {
            // A failure only means it is asked about next time.
            if let Some(Ok(found)) = asking.await {
                shell
                    .update(cx, |shell, cx| {
                        // On another database since, it says nothing.
                        if shell.on_its_own().is_some() {
                            shell.misfit = found;
                            cx.notify();
                        }
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Its own database from now on: nothing written about the other is
    /// used here.
    fn separate(&self, cx: &Context<Self>) {
        let Some(id) = self.saved.as_ref().map(|saved| saved.id) else {
            return;
        };
        let separating = cx.global::<Local>().ask(move |store| store.separate(id));
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(saved)) = separating.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.misfit = None;
                        shell.moved_to(saved, cx);
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// It is the same database, a person says: not asked again.
    fn insist(&mut self, cx: &mut Context<Self>) {
        self.misfit = None;
        if let Some(saved) = &self.saved {
            let (id, group) = (saved.id, saved.group.id);
            cx.global::<Local>().send(move |store| {
                // A failure only means it is asked about next time.
                let done = store.insist(id, group);
                store.noted(done);
            });
        }
        cx.notify();
    }

    /// The page, under the title bar and over everything else.
    pub(super) fn misfit_page(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let found = self.misfit.as_ref()?;
        let saved = self.saved.as_ref()?;
        let (group, here) = (&saved.group.name, &saved.environment);
        let count = |n: usize| units::grouped(u64::try_from(n).unwrap_or(u64::MAX));
        let tables = units::count(
            u64::try_from(found.theirs.count).unwrap_or(u64::MAX),
            "table",
            "tables",
        );
        let matching = match found.shared {
            0 => format!("but none of its {tables} is here."),
            1 => format!("but only 1 of its {tables} is here."),
            n => format!("but only {} of its {tables} are here.", count(n)),
        };
        let page = div()
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .greeting()
                    .child(format!("This doesn\u{2019}t look like {group}")),
            )
            .child(
                div()
                    .prose()
                    .text_color(rgb(palette.muted))
                    .child(format!("It was added as {} of {group}, {matching}", here.name)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .child(side(&found.theirs, group, &found.like, palette))
                    .child(side(&found.ours, &saved.database, saved, palette)),
            )
            .child(div().body().child(
                "Kept apart, nothing you wrote about one is used for the other. You can join them later.",
            ))
            .child(Self::misfit_buttons(saved.id, palette, cx));
        Some(
            div()
                .absolute()
                .top(px(TITLE_BAR))
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .bg(rgb(palette.page))
                .text_color(rgb(palette.work_text))
                .flex()
                .items_center()
                .justify_center()
                .child(page),
        )
    }

    fn misfit_buttons(id: i64, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                Button::new("misfit-separate", "Keep it separate")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "misfit-separate".to_owned())
                    .on_click(cx.listener(|shell, _, _, cx| shell.separate(cx))),
            )
            .child(
                Button::new("misfit-same", "It is the same, join them")
                    .render(palette)
                    .debug_selector(|| "misfit-same".to_owned())
                    .on_click(cx.listener(|shell, _, _, cx| shell.insist(cx))),
            )
            .child(
                Button::new("misfit-edit", "Edit connection")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(
                        cx.listener(move |_, _, _, cx| Self::show_launcher(Ask::Edit(id), cx)),
                    ),
            )
    }
}

/// One database: its name and environment, and the first of its tables,
/// those both have in full ink.
fn side(side: &Side, name: &str, of: &SavedConnection, palette: &Palette) -> Div {
    let hue: Hue = of.environment.hue;
    let more = u64::try_from(side.more()).unwrap_or(u64::MAX);
    div()
        .flex_1()
        .min_w_0()
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S1))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .child(
            div()
                .pb(px(S1))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().body().semibold().truncate().child(name.to_owned()))
                .child(environment_pill(
                    of.environment.name.to_string(),
                    palette.hue(hue),
                    palette,
                )),
        )
        .children(side.tables.iter().map(|(table, both)| {
            div()
                .mono()
                .truncate()
                .when(!both, |d| d.text_color(rgb(palette.muted)))
                .child(SharedString::from(table.to_string()))
        }))
        .when(more > 0, |d| {
            d.child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(format!("and {} more", units::grouped(more))),
            )
        })
}
