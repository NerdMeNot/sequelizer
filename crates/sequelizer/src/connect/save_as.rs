//! Under the form once there is something to save: the connection (a name
//! for a new one, or one of those saved) and which of its environments
//! this is, each guessed and shown, each one press to change. An
//! environment has no name of its own to give. Its picker finds one of the
//! person's or adds a new one, asked only how careful to be with it.

use gpui::{
    Anchor, AnyElement, App, Context, Div, IntoElement, ParentElement as _, SharedString, Stateful,
    Styled as _, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::{Hue, Protection};

use super::form::{Database, Form, Menu};
use super::form_view::{label, note};
use super::guess;
use crate::ai_switch;
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON_SMALL, RADIUS, RADIUS_SMALL, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon, popover_shadow};

/// What a protected environment asks for, and what AI starts at there:
/// said only where it starts on.
fn protected_words(cx: &App) -> &'static str {
    let suggests =
        ai_switch::read(cx).is_some_and(|switches| switches.app && !switches.protected_start_off);
    if suggests {
        " Protected: changes need the connection’s name typed, and the assistant only suggests."
    } else {
        " Protected: changes need the connection’s name typed."
    }
}

impl Form {
    /// The connection it is an environment of, and which one: a name for
    /// a new connection, or one of those saved; never a name of its own.
    pub(super) fn save_as(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let picked = self.environment.name.to_string();
        let environment = picker(
            "pick-environment",
            picked.into(),
            Some(palette.hue(self.environment.hue)),
            self.menu == Some(Menu::Environment),
            palette,
        )
        .on_click(cx.listener(|form, event, window, cx| {
            form.press_menu(Menu::Environment, event, window, cx);
        }));
        let open = self.menu == Some(Menu::Database);
        let database = match self.joined() {
            Some(group) => Some(picker(
                "pick-database",
                group.name.to_string().into(),
                None,
                open,
                palette,
            )),
            None => (!self.databases.is_empty()).then(|| {
                picker(
                    "pick-database",
                    "Or one you have".into(),
                    None,
                    open,
                    palette,
                )
            }),
        };
        let database = database.map(|button| {
            div()
                .relative()
                .child(button.on_click(cx.listener(|form, event, window, cx| {
                    form.press_menu(Menu::Database, event, window, cx);
                })))
                .children(open.then(|| above(self.database_menu(palette, cx))))
        });
        let connection = div()
            .flex()
            .items_center()
            .gap(px(S2))
            // An entity handle is a cheap reference.
            .children(
                self.group
                    .is_none()
                    .then(|| div().w(px(200.)).flex_none().child(self.name.clone())),
            )
            .children(database);
        let environment = div().relative().child(environment).children(
            (self.menu == Some(Menu::Environment))
                .then(|| above(self.environment_menu(palette, cx))),
        );
        let part = |name: &'static str, control: Div| {
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(TIGHT))
                .child(label(palette, name, None))
                .child(control)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .gap(px(S4))
                    .child(part("Connection", connection))
                    .child(part("Environment", environment)),
            )
            .child(note(palette, self.saving_words(cx)))
    }

    /// The saved connection it is, or becomes, an environment of.
    fn joined(&self) -> Option<&Database> {
        let id = self.group?;
        self.databases.iter().find(|d| d.id == id)
    }

    /// Under the environments, when one is added to a saved database:
    /// what joining it shares, and what a protected one asks for.
    pub(super) fn joining_words(&self, cx: &App) -> String {
        let care = if self.environment.is_protected() {
            protected_words(cx)
        } else {
            ""
        };
        match self.joined() {
            Some(group) => format!(
                "Shares what is known about {}, its saved SQL and history.{care}",
                group.name
            ),
            None => care.trim_start().to_owned(),
        }
    }

    /// Why this environment, and which database it joins.
    fn saving_words(&self, cx: &App) -> String {
        let database = self.called(cx);
        let environment = &self.environment;
        let why = if self.chosen.environment {
            format!("{}.", environment.name)
        } else {
            match guess::naming_word(&self.names_there(cx), database, &environment.name) {
                Some(word) => format!("{}, from “{word}” in its names.", environment.name),
                None => format!("{}, until you pick another.", environment.name),
            }
        };
        let care = if environment.is_protected() {
            protected_words(cx)
        } else {
            ""
        };
        let joins = match self.joined() {
            Some(group) => format!(
                " {}’s environments share what is known about it, its questions and dashboards.",
                group.name
            ),
            None => String::new(),
        };
        format!("{why}{care}{joins}")
    }

    /// Find or add an environment.
    pub(super) fn environment_menu(&self, palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        let (typed, exact) = self.environment_typed(cx);
        let needle = typed.to_lowercase();
        let suggested = self.environment_there(cx).map(|e| e.id);
        let rows = self
            .environments
            .iter()
            .filter(|e| e.name.to_lowercase().contains(&needle))
            .map(|environment| {
                let id = environment.id;
                let on = id == self.environment.id;
                div()
                    .id(("environment", u64::try_from(id).unwrap_or_default()))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(S2))
                    .rounded(px(RADIUS))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(palette.dock)))
                    .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                    .child(dot(palette.hue(environment.hue), 8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .medium()
                            .truncate()
                            .child(SharedString::from(environment.name.to_string())),
                    )
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(environment.protection.display_name()),
                    )
                    .when(suggested == Some(id), |d| {
                        d.child(tag("Suggested", palette))
                    })
                    .on_click(cx.listener(move |form, _, _, cx| form.pick_environment(id, cx)))
            })
            .collect::<Vec<_>>();
        let adding = !typed.is_empty() && exact.is_none();
        let listed = !rows.is_empty();
        panel("environment-menu", 300., palette, cx)
            .child(
                div()
                    .p(px(S2))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    // An entity handle is a cheap reference.
                    .child(self.env_query.clone()),
            )
            .when(listed, |d| {
                d.child(div().p(px(S1)).flex().flex_col().children(rows))
            })
            .when(adding, |d| {
                d.child(self.new_environment(typed, palette, cx))
            })
            .when(!adding, |d| {
                d.child(
                    div()
                        .px(px(S3))
                        .py(px(S2))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("Type a new name to add an environment"),
                )
            })
    }

    /// A new environment: the one question is how careful to be.
    fn new_environment(&self, name: &str, palette: &Palette, cx: &Context<Self>) -> Div {
        let kinds = [
            (
                Protection::Personal,
                "Yours to break. Nothing is asked twice.",
            ),
            (
                Protection::Shared,
                "The team’s test data. Writes are shown before they run.",
            ),
            (
                Protection::Protected,
                "Real customers. Changes need the connection’s name typed.",
            ),
        ];
        let choices = kinds.into_iter().enumerate().map(|(at, (kind, detail))| {
            let on = self.new_kind == kind;
            div()
                .id(("kind", at))
                .flex()
                .items_start()
                .gap(px(S2))
                .p(px(S2))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .when(on, |d| {
                    d.border_color(rgb(palette.accent)).bg(rgb(palette.dock))
                })
                .when(!on, |d| {
                    d.border_color(rgb(palette.line))
                        .hover(|s| s.bg(rgb(palette.hover)))
                })
                .child(div().pt(px(HAIR)).child(radio(on, palette)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().medium().child(kind.display_name()))
                        .child(div().caption().text_color(rgb(palette.muted)).child(detail)),
                )
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.new_kind = kind;
                    cx.notify();
                }))
        });
        div()
            .p(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .medium()
                    .child(format!("Add “{name}”. How careful should Sequelizer be?")),
            )
            .children(choices)
            .child(self.new_colours(palette, cx))
            // A cheap reference to the text.
            .children(
                self.env_problem
                    .clone()
                    .map(|why| div().small().text_color(rgb(palette.danger)).child(why)),
            )
            .child(
                div().flex().flex_col().child(
                    Button::new("add-environment", format!("Add {name}"))
                        .kind(Kind::Primary)
                        .render(palette)
                        .justify_center()
                        .on_click(cx.listener(|form, _, _, cx| form.add_environment(cx))),
                ),
            )
    }

    /// The colour of the environment being added: every colour as a
    /// swatch, the one it will get ringed.
    fn new_colours(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let picked = self.new_colour();
        let swatches = Hue::ALL.into_iter().enumerate().map(|(at, hue)| {
            div()
                .id(("colour", at))
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .cursor_pointer()
                .border_color(if hue == picked {
                    rgb(palette.accent)
                } else {
                    rgb(palette.work)
                })
                .child(dot(palette.hue(hue), 14.))
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.new_hue = Some(hue);
                    cx.notify();
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(div().medium().child("Colour"))
            .child(div().flex().items_center().children(swatches))
    }

    /// Which saved connection it is an environment of, or a new one.
    fn database_menu(&self, palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        let choice = |at: usize, group: Option<i64>, name: SharedString, detail: SharedString| {
            let on = self.group == group;
            div()
                .id(("database", at))
                .flex()
                .flex_col()
                .gap(px(HAIR))
                .p(px(S2))
                .rounded(px(RADIUS))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.dock)))
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .child(div().medium().truncate().child(name))
                .child(div().caption().text_color(rgb(palette.muted)).child(detail))
                .on_click(cx.listener(move |form, _, _, cx| form.pick_database(group, cx)))
        };
        let saved = self.databases.iter().enumerate().map(|(at, database)| {
            choice(
                at,
                Some(database.id),
                database.name.to_string().into(),
                // A cheap reference to the text.
                database.detail.clone(),
            )
        });
        let own = choice(
            self.databases.len(),
            None,
            "A new connection".into(),
            "With a name of its own".into(),
        );
        panel("database-menu", 280., palette, cx)
            .child(
                div()
                    .px(px(S3))
                    .pt(px(S2))
                    .pb(px(TIGHT))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Which connection is it part of?"),
            )
            .child(
                div()
                    .px(px(S1))
                    .pb(px(S1))
                    .flex()
                    .flex_col()
                    .children(saved)
                    .children((!self.is_alone()).then_some(own)),
            )
    }
}

/// A picker's button: what is picked, and that it opens.
fn picker(
    id: &'static str,
    picked: SharedString,
    color: Option<u32>,
    open: bool,
    palette: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .px(px(S3))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(if open { palette.accent } else { palette.strong }))
        .bg(rgb(palette.work))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .children(color.map(|color| dot(color, 8.)))
        .child(picked)
        .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
}

/// A picker's panel, closed by a press outside it.
pub(super) fn panel(
    id: &'static str,
    width: f32,
    palette: &Palette,
    cx: &Context<Form>,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .shadow(popover_shadow(palette))
        .body()
        .text_color(rgb(palette.work_text))
        .occlude()
        .on_mouse_down_out(cx.listener(|form, event: &gpui::MouseDownEvent, _, cx| {
            form.press_out(event.position, cx);
        }))
}

/// Over its button, a little above it, drawn over everything else.
pub(super) fn above(panel: Stateful<Div>) -> AnyElement {
    div()
        .absolute()
        .bottom_full()
        .left_0()
        .child(deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .child(div().pb(px(S1)).child(panel)),
        ))
        .into_any_element()
}

/// A word that marks a row: Suggested.
fn tag(text: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(TIGHT))
        .rounded(px(RADIUS_SMALL))
        .bg(rgb(palette.chip))
        .micro()
        .text_color(rgb(palette.chip_text))
        .child(text)
}

/// One of a few, picked or not.
fn radio(on: bool, palette: &Palette) -> Div {
    div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.strong }))
        .bg(rgb(palette.work))
        .when(on, |d| d.child(dot(palette.accent, 6.)))
}
