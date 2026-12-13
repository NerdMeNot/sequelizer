//! "This looks like orders": once a saved connection that stands alone has
//! its catalog read, it is compared with the catalogs cached for the other
//! databases, and if most of its tables match one, a card asks whether it
//! is another environment of it. Never decided by names alone, never
//! without the person: Add joins it, Keep separate never asks again.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, anchored, deferred, div,
    prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_store::{Joining, SavedConnection, Suggestion};

use super::Shell;
use crate::assets::Icon;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon, menu_panel, menu_row};
use crate::windows;

/// The title bar's switcher: this database's other environments.
#[derive(Debug, Default)]
pub(super) struct Switcher {
    /// Every environment and replica of the database, this one too, in
    /// pipeline order.
    pub(super) siblings: Vec<SavedConnection>,
    pub(super) open: bool,
}

/// The card's width.
const WIDTH: f32 = 440.;

impl Shell {
    /// Reads the other environments of this connection's database, for
    /// the switcher.
    pub(super) fn load_siblings(&self, cx: &Context<Self>) {
        let (Some(saved), Some(local)) = (self.saved.as_ref(), cx.try_global::<Local>()) else {
            return;
        };
        let group = saved.group.id;
        let reading = local.ask(move |store| {
            let order = store.environments()?;
            let at = |id: i64| order.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
            let mut members: Vec<SavedConnection> = store
                .connections()?
                .into_iter()
                .filter(|c| c.group.id == group)
                .collect();
            members.sort_by_key(|c| (at(c.environment.id), c.replica));
            Ok::<_, sequelizer_store::Error>(members)
        });
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(members)) = reading.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.switcher.siblings = members;
                        shell.dev_step(cx);
                        shell.dev_compare(cx);
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// `SEQUELIZER_DEV_STEP=down|up`: ⌃⌘↓ or ⌃⌘↑ once the environments
    /// are read, in the window `SEQUELIZER_DEV_SAVED` opened only (the
    /// one it opens doesn't step on). For development, never in normal use.
    fn dev_step(&mut self, cx: &mut Context<Self>) {
        let Ok(step) = std::env::var("SEQUELIZER_DEV_STEP") else {
            return;
        };
        let first = std::env::var("SEQUELIZER_DEV_SAVED")
            .ok()
            .and_then(|id| id.parse::<i64>().ok());
        if first.is_some() && first == self.saved.as_ref().map(|s| s.id) {
            self.step_environment(step == "down", cx);
        }
    }

    /// `SEQUELIZER_DEV_COMPARE=<schema.table>|sql:<query>`: compares that
    /// table or query with the next environment once the environments are
    /// read, in the window `SEQUELIZER_DEV_SAVED` opened only. For development, never in
    /// normal use.
    fn dev_compare(&mut self, cx: &mut Context<Self>) {
        let Ok(asked) = std::env::var("SEQUELIZER_DEV_COMPARE") else {
            return;
        };
        let first = std::env::var("SEQUELIZER_DEV_SAVED")
            .ok()
            .and_then(|id| id.parse::<i64>().ok());
        if first.is_none() || first != self.saved.as_ref().map(|s| s.id) {
            return;
        }
        let what = match asked.strip_prefix("sql:") {
            Some(sql) => Some(super::compare::What::Query(sql.into())),
            None => asked
                .split_once('.')
                .map(|(schema, name)| super::compare::What::Table {
                    schema: schema.into(),
                    name: name.into(),
                }),
        };
        if let Some(what) = what {
            self.pending_compare = Some(what);
            cx.notify();
        }
    }

    /// Opens (or brings forward) `id`'s window, with this tab's SQL in a
    /// new tab there, unrun.
    pub(super) fn switch_to(&mut self, id: i64, cx: &mut Context<Self>) {
        self.switcher.open = false;
        let Some(other) = self.switcher.siblings.iter().find(|s| s.id == id) else {
            return;
        };
        let sql = self
            .active_tab()
            .map(|tab| tab.editor.read(cx).text().trim())
            .filter(|sql| !sql.is_empty())
            // The other window's tab owns its copy.
            .map(Box::<str>::from);
        // That window keeps its own copies of the settings and of where
        // the SQL came from.
        let other = other.clone();
        let from = self.environment().map(|e| Box::<str>::from(&*e.name));
        cx.defer(move |cx| windows::open_saved_from(other, sql, from, cx));
        cx.notify();
    }

    /// "staging ▾": this database's environments, one pressed to switch.
    pub(super) fn switcher(
        &self,
        environment: &sequelizer_store::Environment,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let color = palette.hue(environment.hue);
        let chip = div()
            .id("environment-switcher")
            .h(px(22.))
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(color))
            .text_color(rgb(color))
            .small()
            .semibold()
            .cursor_pointer()
            .child(environment.name.to_string())
            .child(icon(Icon::ChevronDown, ICON_SMALL, color))
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.switcher.open = !shell.switcher.open;
                cx.notify();
            }));
        div()
            .relative()
            .child(chip)
            .when(self.switcher.open, |d| {
                d.child(self.switcher_menu(palette, cx))
            })
            .into_any_element()
    }

    fn switcher_menu(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let here = self.saved.as_ref().map(|s| s.id);
        let rows = self.switcher.siblings.iter().map(|member| {
            let id = member.id;
            let on = Some(id) == here;
            div()
                .id(("environment", u64::try_from(id).unwrap_or_default()))
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S2))
                .h(px(30.))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(dot(palette.hue(member.environment.hue), 8.))
                .child(div().semibold().child(member.environment.name.to_string()))
                .when(member.replica, |d| {
                    d.child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("replica"),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .small()
                        .mono()
                        .text_color(rgb(palette.muted))
                        .child(member.name.to_string()),
                )
                .when(on, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                })
                .when(!on, |d| {
                    d.on_click(cx.listener(move |shell, _, _, cx| shell.switch_to(id, cx)))
                })
        });
        let group = self.saved.as_ref().map(|s| s.group.name.to_string());
        div().absolute().top_full().left_0().child(deferred(
            anchored().child(
                menu_panel(palette)
                    .id("environment-menu")
                    .min_w(px(320.))
                    .occlude()
                    .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                        shell.switcher.open = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .px(px(S2))
                            .py(px(S1))
                            .caption()
                            .text_color(rgb(palette.muted))
                            .children(group),
                    )
                    .children(rows)
                    .child(
                        menu_row("compare-environments", "Compare environments", None, true, palette)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.switcher.open = false;
                                shell.open_database(super::DatabasePage::Environments, window, cx);
                            })),
                    )
                    .child(
                        menu_row("database-knowledge", "What's known about it", None, true, palette)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.switcher.open = false;
                                shell.open_database(super::DatabasePage::Knowledge, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .px(px(S2))
                            .pt(px(S2))
                            .pb(px(S1))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Opens in this window, with this tab's SQL in a new tab. Nothing runs until you run it."),
                    ),
            ),
        ))
    }

    /// Asks the store whether the window's connection looks like another
    /// saved database, from the catalog just read.
    pub(super) fn look_for_group(&self, catalog: &Arc<Catalog>, cx: &Context<Self>) {
        let (Some(saved), Some(local)) = (self.saved.as_ref(), cx.try_global::<Local>()) else {
            return;
        };
        let id = saved.id;
        // The store's thread holds its own handle to the shared catalog.
        let catalog = Arc::clone(catalog);
        let asking = local.ask(move |store| store.suggest_group(id, &catalog));
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(Some(found))) = asking.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.group_suggestion = Some(found);
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Joins the suggested database, then reads the connection back.
    fn join_suggested(&mut self, cx: &mut Context<Self>) {
        let (Some(found), Some(saved), Some(local)) = (
            self.group_suggestion.take(),
            self.saved.as_ref(),
            cx.try_global::<Local>(),
        ) else {
            return;
        };
        let id = saved.id;
        let joining = local.ask(move |store| {
            store.move_to_group(id, Joining::Group(found.group.id), found.as_replica)?;
            Ok::<_, sequelizer_store::Error>(store.connections()?.into_iter().find(|c| c.id == id))
        });
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(Some(saved))) = joining.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.saved = Some(saved);
                        shell.load_siblings(cx);
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Never asks about that database again for this connection.
    fn keep_separate(&mut self, cx: &mut Context<Self>) {
        let (Some(found), Some(saved), Some(local)) = (
            self.group_suggestion.take(),
            self.saved.as_ref(),
            cx.try_global::<Local>(),
        ) else {
            return;
        };
        let id = saved.id;
        // A failure only means being asked again next time.
        local.send(move |store| {
            store.keep_apart(id, found.group.id).ok();
        });
        cx.notify();
    }

    /// The card, at the top right over the work, moving nothing.
    pub(super) fn group_card(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let found = self.group_suggestion.as_ref()?;
        let saved = self.saved.as_ref()?;
        Some(
            div()
                .absolute()
                .top(px(56.))
                .right(px(S4))
                .w(px(WIDTH))
                .p(px(S4))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(div().headline().child(SharedString::from(format!(
                    "This looks like {}",
                    found.group.name
                ))))
                .child(div().small().child(words(found, saved, palette)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(dot(palette.hue(saved.environment.hue), 8.))
                        .child(div().small().semibold().child(SharedString::from(
                            if found.as_replica {
                                format!("Joins as a {} replica", saved.environment.name)
                            } else {
                                format!("Joins as {}", saved.environment.name)
                            },
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(S2))
                        .child(
                            Button::new("group-keep-apart", "Keep separate")
                                .kind(Kind::Quiet)
                                .render(palette)
                                .on_click(cx.listener(|shell, _, _, cx| shell.keep_separate(cx))),
                        )
                        .child(
                            Button::new(
                                "group-join",
                                SharedString::from(format!("Add to {}", found.group.name)),
                            )
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(|shell, _, _, cx| shell.join_suggested(cx))),
                        ),
                ),
        )
    }
}

/// What matched, and what joining gives and keeps.
fn words(found: &Suggestion, saved: &SavedConnection, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(SharedString::from(format!(
            "{} of its {} tables match {}'s, by schema and name.",
            found.likeness.shared, found.likeness.total, found.group.name
        )))
        .child(
            div()
                .text_color(rgb(palette.muted))
                .child(SharedString::from(format!(
                    "Added, {} shares {}'s knowledge, saved SQL and history. Its login, safety and AI settings stay its own.",
                    saved.name, found.group.name
                ))),
        )
        .when(found.likeness.shared < found.likeness.total, |d| {
            d.child(div().text_color(rgb(palette.muted)).child(
                "Tables only here are shown as such; nothing is copied anywhere.",
            ))
        })
}
