//! Settings › Environments: the person's own environments, named as their
//! team names them, in pipeline order, each of one kind that decides what
//! Sequelizer allows there, and a colour. Making one less protected asks
//! for its name; everything else is kept as it is pressed.

use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_engine::{Hue, Protection};
use sequelizer_store::{Environment, EnvironmentProblem, Store};

use super::{Saved, Settings, card, note, row, sheet, title};
use crate::assets::Icon;
use crate::field::TextField;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{ICON, ICON_BUTTON, RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon, icon_button, segmented};

/// The kinds as they are offered, the most guarded last.
const KINDS: [Protection; 3] = [
    Protection::Personal,
    Protection::Shared,
    Protection::Protected,
];

/// The page's own state: what is being renamed or made less protected,
/// and why the last change wasn't kept.
pub struct EnvironmentsPage {
    renaming: Option<i64>,
    rename: Entity<TextField>,
    add: Entity<TextField>,
    /// A new one's name is being typed.
    adding: bool,
    /// The one whose colours are shown to pick from.
    colouring: Option<i64>,
    /// A step away from protected, waiting for the environment's name.
    lowering: Option<(i64, Protection)>,
    problem: Option<SharedString>,
}

impl EnvironmentsPage {
    pub fn new(rename: Entity<TextField>, add: Entity<TextField>) -> Self {
        Self {
            renaming: None,
            rename,
            add,
            adding: false,
            colouring: None,
            lowering: None,
            problem: None,
        }
    }

    /// Where a new one's name is typed: for tests.
    #[cfg(test)]
    pub fn add_field(&self) -> &Entity<TextField> {
        &self.add
    }

    /// Forgets what was half done: leaving the page drops it.
    pub fn reset(&mut self) {
        self.renaming = None;
        self.adding = false;
        self.colouring = None;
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
                let taken: Vec<Hue> = store.environments()?.iter().map(|e| e.hue).collect();
                let hue = Hue::free(&taken);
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
                    let changed = problem.is_none();
                    settings.environments.problem = problem;
                    Self::reload(cx);
                    if changed {
                        // An open window's writes ask by its environment.
                        cx.defer(crate::windows::saved_changed);
                    }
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
            |e| (e.name.clone(), to, e.hue),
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
            |e| (e.name.clone(), to, e.hue),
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
        self.environments.adding = false;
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
        let only = saved.environments.len() <= 1;
        let rows = saved.environments.iter().enumerate();
        let rows = rows.map(|(at, environment)| {
            let of = saved.environment_use.iter();
            let used = of
                .filter(|(id, _)| *id == environment.id)
                .map(|(_, used)| *used)
                .sum();
            self.environment_row(environment, at, (used, only), palette, cx)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(title(
                palette,
                "Environments",
                "In the order work moves through them. Any colour for any of them.",
            ))
            .child(
                sheet(palette)
                    .children(rows)
                    .child(self.add_row(palette, cx)),
            )
            .children(
                self.environments
                    .problem
                    .clone() // a cheap shared string
                    .map(|problem| div().small().text_color(rgb(palette.danger)).child(problem)),
            )
            .child(
                div()
                    .px(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .children(KINDS.map(|kind| kind_line(kind, palette))),
            )
    }

    /// One environment: held to be moved, its colour and name pressed to be
    /// changed. `use_of` is how many connections are in it, and whether it
    /// is the only one.
    fn environment_row(
        &self,
        environment: &Environment,
        at: usize,
        use_of: (u32, bool),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = environment.id;
        let (used, only) = use_of;
        let said = match used {
            0 => "Nothing in it yet".to_owned(),
            1 => "1 connection".to_owned(),
            n => format!("{n} connections"),
        };
        let kind = segmented(
            palette,
            SharedString::from(format!("env-kind-{id}")),
            KINDS.map(|p| (p, p.display_name(), None)),
            environment.protection,
            cx,
            move |settings, to, window, cx| settings.pick_kind(id, to, window, cx),
        );
        // What is dragged says itself: its own copy of the name.
        let held = Held {
            id,
            name: environment.name.to_string().into(),
        };
        let grip = div()
            .id(SharedString::from(format!("env-grip-{id}")))
            .debug_selector(move || format!("env-grip-{id}"))
            .cursor_grab()
            .child(icon(Icon::Grip, ICON, palette.muted))
            .on_drag(held, |held, _, _, cx| cx.new(|_| held.clone()));
        let colouring = self.environments.colouring == Some(id);
        let colour = div()
            .id(SharedString::from(format!("env-colour-{id}")))
            .debug_selector(move || format!("env-colour-{id}"))
            .size(px(ICON_BUTTON))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .child(dot(palette.hue(environment.hue), 10.))
            .on_click(cx.listener(move |settings, _, _, cx| {
                let open = settings.environments.colouring == Some(id);
                settings.environments.colouring = (!open).then_some(id);
                cx.notify();
            }));
        // An empty slot where it can't go, so the rows line up.
        let remove = if used == 0 && !only {
            icon_button(
                SharedString::from(format!("env-remove-{id}")),
                Icon::Trash,
                palette.muted,
                palette,
            )
            .debug_selector(move || format!("env-remove-{id}"))
            .on_click(cx.listener(move |settings, _, _, cx| {
                settings.edit_environment(Edit::Remove(id), cx);
            }))
            .into_any_element()
        } else {
            div().size(px(ICON_BUTTON)).flex_none().into_any_element()
        };
        let line = row(palette)
            .gap(px(S2))
            .child(grip)
            .child(colour)
            .child(self.name_of(environment, palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(said),
            )
            .child(remove)
            .child(kind);
        let over = palette.selection;
        div()
            .drag_over::<Held>(move |style, _, _, _| style.bg(rgb(over)))
            .on_drop(cx.listener(move |settings, held: &Held, _, cx| {
                if held.id != id {
                    settings.edit_environment(Edit::Move(held.id, at), cx);
                }
            }))
            .child(line)
            .when(colouring, |d| d.child(swatches(environment, palette, cx)))
    }

    /// Its name, pressed to be typed over in place.
    fn name_of(
        &self,
        environment: &Environment,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = environment.id;
        if self.environments.renaming != Some(id) {
            return div()
                .id(SharedString::from(format!("env-name-{id}")))
                .debug_selector(move || format!("env-name-{id}"))
                .cursor_pointer()
                .semibold()
                .child(environment.name.to_string())
                .on_click(cx.listener(move |settings, _, window, cx| {
                    settings.start_rename(id, window, cx);
                }))
                .into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            // An entity handle is a cheap reference.
            .child(div().w(px(180.)).child(self.environments.rename.clone()))
            .child(
                Button::new("env-rename-keep", "Rename")
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| settings.finish_rename(cx))),
            )
            .child(
                Button::new("env-rename-cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| {
                        settings.environments.renaming = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The last row: pressed, a name is typed in it.
    fn add_row(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if !self.environments.adding {
            return row(palette)
                .id("env-new")
                .debug_selector(|| "env-new".to_owned())
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .text_color(rgb(palette.muted))
                .child(icon(Icon::Plus, ICON, palette.muted))
                .child("Add environment")
                .on_click(cx.listener(|settings, _, window, cx| {
                    settings.environments.adding = true;
                    let add = settings.environments.add.read(cx);
                    add.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }))
                .into_any_element();
        }
        row(palette)
            // An entity handle is a cheap reference.
            .child(div().w(px(220.)).child(self.environments.add.clone()))
            .child(
                Button::new("env-add", "Add")
                    .small()
                    .disabled(self.environments.add.read(cx).text().trim().is_empty())
                    .render(palette)
                    .debug_selector(|| "env-add".to_owned())
                    .on_click(cx.listener(|settings, _, _, cx| settings.add_environment(cx))),
            )
            .child(
                Button::new("env-add-cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|settings, _, _, cx| {
                        settings.environments.adding = false;
                        cx.notify();
                    })),
            )
            .child(note(
                palette,
                "Shared to start with, before your first protected one.",
            ))
            .into_any_element()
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

/// An environment held to be moved, drawn as its name under the pointer.
#[derive(Debug, Clone)]
struct Held {
    id: i64,
    name: SharedString,
}

impl gpui::Render for Held {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::theme::palette(cx);
        div()
            .ui()
            .body()
            .px(px(S3))
            .py(px(S1))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.raised))
            .text_color(rgb(palette.work_text))
            .semibold()
            .child(self.name.clone()) // a cheap shared string
    }
}

/// Every colour in a line; the one `environment` has is ringed.
fn swatches(environment: &Environment, palette: &Palette, cx: &Context<Settings>) -> Div {
    let id = environment.id;
    div()
        .px(px(S4))
        .pb(px(S3))
        .flex()
        .gap(px(S1))
        .children(Hue::ALL.into_iter().map(|hue| {
            let on = hue == environment.hue;
            div()
                .id(SharedString::from(format!("env-hue-{id}-{}", hue.key())))
                .debug_selector(move || format!("env-hue-{id}-{}", hue.key()))
                .size(px(ICON_BUTTON))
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
                .child(dot(palette.hue(hue), 14.))
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.environments.colouring = None;
                    settings.change_environment(
                        id,
                        // The store's own: the name is sent back as it is.
                        |e| (e.name.clone(), e.protection, hue),
                        cx,
                    );
                    cx.notify();
                }))
        }))
}

/// What a kind decides, in its own words.
fn kind_line(kind: Protection, palette: &Palette) -> Div {
    div()
        .flex()
        .gap(px(S3))
        .small()
        .text_color(rgb(palette.muted))
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .medium()
                .child(kind.display_name()),
        )
        .child(div().flex_1().min_w_0().child(kind.describe()))
}
