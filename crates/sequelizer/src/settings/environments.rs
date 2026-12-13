//! Settings › Environments: the person's own environments, named as their
//! team names them, in pipeline order, each of one kind that decides what
//! Sequelizer allows there, and a colour. Making one less protected asks
//! for its name; everything else is kept as it is pressed.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_engine::{Hue, Protection};
use sequelizer_store::{Environment, EnvironmentProblem, Store};

use super::{Saved, Settings, card, cell, header, heading, note};
use crate::assets::Icon;
use crate::field::TextField;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{ICON_BUTTON, RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon_button, segmented};

/// The page's own state: what is being renamed or made less protected,
/// and why the last change wasn't kept.
pub struct EnvironmentsPage {
    renaming: Option<i64>,
    rename: Entity<TextField>,
    add: Entity<TextField>,
    /// A step away from protected, waiting for the environment's name.
    lowering: Option<(i64, Protection)>,
    problem: Option<SharedString>,
}

impl EnvironmentsPage {
    pub const fn rename_field(&self) -> &Entity<TextField> {
        &self.rename
    }

    pub const fn add_field(&self) -> &Entity<TextField> {
        &self.add
    }

    pub fn new(rename: Entity<TextField>, add: Entity<TextField>) -> Self {
        Self {
            renaming: None,
            rename,
            add,
            lowering: None,
            problem: None,
        }
    }

    /// Forgets what was half done: leaving the page drops it.
    pub fn reset(&mut self) {
        self.renaming = None;
        self.lowering = None;
        self.problem = None;
    }
}

impl std::fmt::Debug for EnvironmentsPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvironmentsPage")
            .field("renaming", &self.renaming)
            .field("lowering", &self.lowering)
            .finish_non_exhaustive()
    }
}

/// One change to an environment, made on the store's thread.
#[derive(Debug, Clone)]
enum Edit {
    Add(Box<str>),
    Change {
        id: i64,
        name: Box<str>,
        protection: Protection,
        hue: Hue,
    },
    Move(i64, usize),
    Remove(i64),
}

impl Edit {
    /// Makes the change; a refusal comes back as words to show.
    fn apply(self, store: &mut Store) -> sequelizer_store::Result<Option<EnvironmentProblem>> {
        let refused = match self {
            Self::Add(name) => {
                let hue = free_hue(&store.environments()?, Protection::Shared);
                store.add_environment(&name, Protection::Shared, hue)?.err()
            }
            Self::Change {
                id,
                name,
                protection,
                hue,
            } => store.change_environment(id, &name, protection, hue)?.err(),
            Self::Move(id, to) => {
                store.move_environment(id, to)?;
                None
            }
            Self::Remove(id) => store.remove_environment(id)?.err(),
        };
        Ok(refused)
    }
}

/// A colour of `protection`'s that no environment has yet, else its first.
fn free_hue(environments: &[Environment], protection: Protection) -> Hue {
    let hues = protection.hues();
    hues.iter()
        .copied()
        .find(|hue| environments.iter().all(|e| e.hue != *hue))
        .or_else(|| hues.first().copied())
        .unwrap_or(Hue::Grey)
}

impl Settings {
    /// Makes `edit`, then reads everything again.
    fn edit_environment(&mut self, edit: Edit, cx: &Context<Self>) {
        self.environments.problem = None;
        let Some(local) = cx.try_global::<Local>() else {
            return;
        };
        let asking = local.ask(move |store| edit.apply(store));
        cx.spawn(async move |settings, cx| {
            let problem = match asking.await {
                Some(Ok(None)) => None,
                Some(Ok(Some(problem))) => Some(SharedString::from(problem.to_string())),
                Some(Err(error)) => Some(SharedString::from(error.to_string())),
                None => Some(SharedString::from("Sequelizer's own file isn't open.")),
            };
            settings
                .update(cx, |settings, cx| {
                    settings.environments.problem = problem;
                    Self::reload(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn environment_named(&self, id: i64) -> Option<&Environment> {
        self.saved
            .as_ref()
            .and_then(|saved| saved.environments.iter().find(|e| e.id == id))
    }

    /// Keeps `id`'s name, kind and colour, as changed by `change`.
    fn change_environment(
        &mut self,
        id: i64,
        change: impl FnOnce(&Environment) -> (Box<str>, Protection, Hue),
        cx: &Context<Self>,
    ) {
        let Some(environment) = self.environment_named(id) else {
            return;
        };
        let (name, protection, hue) = change(environment);
        self.edit_environment(
            Edit::Change {
                id,
                name,
                protection,
                hue,
            },
            cx,
        );
    }

    fn pick_kind(&mut self, id: i64, to: Protection, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.environment_named(id).map(|e| e.protection) else {
            return;
        };
        if from == to {
            return;
        }
        if from.lowering_to(to) {
            self.environments.lowering = Some((id, to));
            self.confirm.update(cx, |field, cx| {
                field.set_text("", cx);
                field.focus_handle(cx).focus(window, cx);
            });
            cx.notify();
            return;
        }
        self.change_environment(
            id,
            // The store's own: the name is sent back as it is.
            |e| (e.name.clone(), to, e.hue.within(to)),
            cx,
        );
    }

    /// Makes the step away from protected once its name is typed.
    pub(super) fn allow_lowering(&mut self, cx: &Context<Self>) {
        let Some((id, to)) = self.environments.lowering else {
            return;
        };
        let typed = self.confirm.read(cx).text().trim();
        if !self
            .environment_named(id)
            .is_some_and(|e| e.name.eq_ignore_ascii_case(typed))
        {
            return;
        }
        self.environments.lowering = None;
        self.change_environment(
            id,
            // The store's own: the name is sent back as it is.
            |e| (e.name.clone(), to, e.hue.within(to)),
            cx,
        );
    }

    fn start_rename(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.environment_named(id).map(|e| e.name.to_string()) else {
            return;
        };
        self.environments.renaming = Some(id);
        self.environments.rename.update(cx, |field, cx| {
            field.set_text(&name, cx);
            field.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, cx: &Context<Self>) {
        let Some(id) = self.environments.renaming.take() else {
            return;
        };
        let typed: Box<str> = self.environments.rename.read(cx).text().trim().into();
        self.change_environment(id, |e| (typed, e.protection, e.hue), cx);
    }

    pub(super) fn add_environment(&mut self, cx: &mut Context<Self>) {
        let typed: Box<str> = self.environments.add.read(cx).text().trim().into();
        if typed.is_empty() {
            return;
        }
        self.environments
            .add
            .update(cx, |field, cx| field.set_text("", cx));
        self.edit_environment(Edit::Add(typed), cx);
    }

    pub(super) fn environments_page(
        &self,
        saved: &Saved,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        if let Some((id, to)) = self.environments.lowering
            && let Some(environment) = saved.environments.iter().find(|e| e.id == id)
        {
            return self.lowering_card(environment, to, saved, palette, cx);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(
                palette,
                "Environments",
                "Name them as your team does. What Sequelizer allows in each comes from its kind, never its name.",
            ))
            .child(pipeline(&saved.environments, palette))
            .child(self.environment_table(saved, palette, cx))
            .child(kinds_card(palette))
    }

    fn environment_table(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        let last = saved.environments.len().saturating_sub(1);
        let only = saved.environments.len() <= 1;
        card(palette)
            .gap(px(S2))
            .child(heading(
                palette,
                "Your environments",
                "In pipeline order: changes travel from the top down.",
            ))
            .child(header(
                palette,
                &[
                    ("Name", 0.),
                    ("Kind", 300.),
                    ("Colour", 96.),
                    ("Used by", 110.),
                    ("", 96.),
                ],
            ))
            .children(
                saved
                    .environments
                    .iter()
                    .enumerate()
                    .map(|(at, environment)| {
                        let used = saved
                            .environment_use
                            .iter()
                            .find(|(id, _)| *id == environment.id)
                            .map_or(0, |(_, used)| *used);
                        self.environment_row(environment, at, last, used, only, palette, cx)
                    }),
            )
            .child(self.add_row(palette, cx))
            .children(
                self.environments
                    .problem
                    .clone()
                    .map(|problem| div().small().text_color(rgb(palette.danger)).child(problem)),
            )
            .child(note(
                palette,
                "A window that is open keeps what it had until it connects again.",
            ))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one row's facts, drawn in one place"
    )]
    fn environment_row(
        &self,
        environment: &Environment,
        at: usize,
        last: usize,
        used: u32,
        only: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = environment.id;
        let renaming = self.environments.renaming == Some(id);
        let name: AnyElement = if renaming {
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().w(px(180.)).child(self.environments.rename.clone()))
                .child(
                    Button::new(
                        SharedString::from(format!("env-rename-keep-{id}")),
                        "Rename",
                    )
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| settings.finish_rename(cx))),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("env-rename-cancel-{id}")),
                        "Cancel",
                    )
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| {
                        settings.environments.renaming = None;
                        cx.notify();
                    })),
                )
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("env-name-{id}")))
                .flex()
                .items_center()
                .gap(px(S2))
                .cursor_pointer()
                .child(dot(palette.hue(environment.hue), 8.))
                .child(div().semibold().child(environment.name.to_string()))
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.start_rename(id, window, cx);
                }))
                .into_any_element()
        };
        let kind = segmented(
            palette,
            SharedString::from(format!("env-kind-{id}")),
            Protection::ALL.map(|p| (p, p.display_name(), None)),
            environment.protection,
            cx,
            move |settings, to, window, cx| settings.pick_kind(id, to, window, cx),
        );
        let used_by = match used {
            0 => "Nothing yet".to_owned(),
            1 => "1 connection".to_owned(),
            n => format!("{n} connections"),
        };
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .py(px(S2))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(cell(0.).child(name))
            .child(cell(300.).child(div().flex().child(kind)))
            .child(cell(96.).child(swatches(environment, palette, cx)))
            .child(
                cell(110.)
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(used_by),
            )
            .child(cell(96.).child(row_actions(id, at, last, used == 0 && !only, palette, cx)))
    }

    fn add_row(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .pt(px(S2))
            .child(div().w(px(220.)).child(self.environments.add.clone()))
            .child(
                Button::new("env-add", "Add environment")
                    .icon(Icon::Plus)
                    .small()
                    .disabled(self.environments.add.read(cx).text().trim().is_empty())
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| settings.add_environment(cx))),
            )
            .child(note(
                palette,
                "A new one is shared, and goes just before your first protected one.",
            ))
    }

    fn lowering_card(
        &self,
        environment: &Environment,
        to: Protection,
        saved: &Saved,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let name = &environment.name;
        let typed_right = self
            .confirm
            .read(cx)
            .text()
            .trim()
            .eq_ignore_ascii_case(name);
        let connections: Vec<SharedString> = saved
            .connections
            .iter()
            .filter(|c| c.saved.environment.id == environment.id)
            .map(|c| SharedString::from(format!("· {}", c.saved.name)))
            .collect();
        div().pt(px(S4)).child(
            card(palette)
                .gap(px(S4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(dot(palette.hue(Hue::Red), 8.))
                        .child(div().headline().child(SharedString::from(format!(
                            "Make {name} {}?",
                            to.display_name().to_lowercase()
                        )))),
                )
                .child(div().child(SharedString::from(format!(
                    "{name} is protected today. As {}: {}",
                    to.display_name().to_lowercase(),
                    to.describe()
                ))))
                .child(note(
                    palette,
                    "Its connections keep their AI access and privacy as they are; raise them yourself where you want more.",
                ))
                .when(!connections.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .p(px(S3))
                            .rounded(px(RADIUS))
                            .bg(rgb(palette.input))
                            .child(div().small().semibold().child("Connections in it"))
                            .children(connections.into_iter().map(|c| div().small().child(c))),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .small()
                                .medium()
                                .text_color(rgb(palette.muted))
                                .child(SharedString::from(format!("Type {name} to confirm"))),
                        )
                        .child(div().w(px(320.)).child(self.confirm.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            Button::new("lower-keep", "Keep it protected")
                                .render(palette)
                                .on_click(cx.listener(|settings, _, _, cx| {
                                    settings.environments.lowering = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(
                                "lower-allow",
                                SharedString::from(format!(
                                    "Make it {}",
                                    to.display_name().to_lowercase()
                                )),
                            )
                            .kind(Kind::Primary)
                            .disabled(!typed_right)
                            .render(palette)
                            .on_click(cx.listener(|settings, _, _, cx| settings.allow_lowering(cx))),
                        ),
                ),
        )
    }
}

/// The pipeline, left to right: where changes go next.
fn pipeline(environments: &[Environment], palette: &Palette) -> Div {
    let steps = environments.iter().enumerate().flat_map(|(at, e)| {
        let arrow = (at > 0).then(|| {
            div()
                .text_color(rgb(palette.muted))
                .child("→")
                .into_any_element()
        });
        let step = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(S2))
            .h(px(24.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.hue(e.hue)))
            .small()
            .semibold()
            .child(dot(palette.hue(e.hue), 7.))
            .child(e.name.to_string())
            .into_any_element();
        arrow.into_iter().chain(std::iter::once(step))
    });
    card(palette)
        .child(heading(
            palette,
            "Pipeline",
            "The order changes usually travel in. It decides what \u{201c}on its way\u{201d} means.",
        ))
        .child(div().flex().flex_wrap().items_center().gap(px(S2)).children(steps))
}

/// The colours `environment`'s kind may take; the one it has is ringed.
fn swatches(environment: &Environment, palette: &Palette, cx: &Context<Settings>) -> Div {
    let id = environment.id;
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .children(environment.protection.hues().iter().map(|&hue| {
            let on = hue == environment.hue;
            div()
                .id(SharedString::from(format!("env-hue-{id}-{}", hue.key())))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if on {
                    rgb(palette.hue(hue))
                } else {
                    gpui::transparent_black().into()
                })
                .cursor_pointer()
                .child(dot(palette.hue(hue), 10.))
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.change_environment(
                        id,
                        // The store's own: the name is sent back as it is.
                        |e| (e.name.clone(), e.protection, hue),
                        cx,
                    );
                }))
        }))
}

/// Earlier, later, and remove (only when nothing is in it).
fn row_actions(
    id: i64,
    at: usize,
    last: usize,
    removable: bool,
    palette: &Palette,
    cx: &Context<Settings>,
) -> Div {
    let muted = palette.muted;
    // An empty slot where a button isn't offered, so rows line up.
    let slot = || div().size(px(ICON_BUTTON)).flex_none();
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .when(at == 0, |d| d.child(slot()))
        .when(at > 0, |d| {
            d.child(
                icon_button(
                    SharedString::from(format!("env-up-{id}")),
                    Icon::ArrowUp,
                    muted,
                    palette,
                )
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.edit_environment(Edit::Move(id, at - 1), cx);
                })),
            )
        })
        .when(at < last, |d| {
            d.child(
                icon_button(
                    SharedString::from(format!("env-down-{id}")),
                    Icon::ArrowDown,
                    muted,
                    palette,
                )
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.edit_environment(Edit::Move(id, at + 1), cx);
                })),
            )
        })
        .when(at >= last, |d| d.child(slot()))
        .when(removable, |d| {
            d.child(
                icon_button(
                    SharedString::from(format!("env-remove-{id}")),
                    Icon::Trash,
                    muted,
                    palette,
                )
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.edit_environment(Edit::Remove(id), cx);
                })),
            )
        })
}

/// What each kind decides, in its own words.
fn kinds_card(palette: &Palette) -> Div {
    card(palette)
        .gap(px(S2))
        .child(heading(
            palette,
            "What each kind decides",
            "Safety follows the kind, so renaming never loosens anything.",
        ))
        .children(Protection::ALL.map(|protection| {
            let hue = protection.hues().first().copied().unwrap_or(Hue::Grey);
            div()
                .flex()
                .items_start()
                .gap(px(S3))
                .py(px(S1))
                .child(
                    div()
                        .w(px(120.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .semibold()
                        .child(dot(palette.hue(hue), 7.))
                        .child(protection.display_name()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .small()
                        .child(protection.describe()),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(id: i64, protection: Protection, hue: Hue) -> Environment {
        Environment {
            id,
            name: format!("e{id}").into(),
            protection,
            hue,
        }
    }

    #[test]
    fn a_new_environment_takes_a_colour_nobody_has() {
        let taken = [
            environment(1, Protection::Shared, Hue::Amber),
            environment(2, Protection::Shared, Hue::Blue),
        ];
        assert_eq!(free_hue(&taken, Protection::Shared), Hue::Purple);
        let all = [
            environment(1, Protection::Shared, Hue::Amber),
            environment(2, Protection::Shared, Hue::Blue),
            environment(3, Protection::Shared, Hue::Purple),
        ];
        assert_eq!(free_hue(&all, Protection::Shared), Hue::Amber);
        assert_eq!(free_hue(&[], Protection::Protected), Hue::Red);
    }
}
