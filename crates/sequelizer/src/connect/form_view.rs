//! The form as drawn, from the Connections boards: the engines in a row,
//! one card with a tab for each way to say where the database is, Save as
//! once there is something to save, the steps while it connects, and the
//! way forward.

use gpui::Focusable as _;
use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, KeyBinding, ParentElement as _, Render,
    SharedString, Stateful, Styled as _, Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_engine::{ConnectProblem, Engine, TlsMode};
use sequelizer_store::PasswordFrom;

use super::form::{Form, FormEvent, Key, Row, State, Tab};
use super::steps;
use super::token::secret_label;
use crate::assets::Icon;
use crate::field::TextField;
use crate::theme::size::{
    HAIR, ICON_SMALL, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TIGHT,
};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, dot, icon, mark, segmented, tip};

/// How the bastion is signed in to, as its switch says it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Signs {
    Agent,
    File,
    Password,
}

actions!(connect, [CloseForm]);

/// The form's own context, for esc.
const CONTEXT: &str = "ConnectForm";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseForm, Some(CONTEXT)),
        KeyBinding::new("escape", CloseForm, Some("ConnectForm > TextField")),
    ]);
}

/// The form's column, as the boards draw it.
pub(super) const COLUMN: f32 = 560.;
/// Space between the form's groups.
const GROUP: f32 = 20.;
/// Space between a card's rows, and around them.
const INSIDE: f32 = 14.;
const CARD_PAD: f32 = 20.;

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.file.wants_keyboard) {
            self.focus(window, cx);
        }
        self.watch(window, cx);
        if let Some(field) = self.wants_keyboard.take() {
            window.focus(&field, cx);
        }
        let palette = theme::palette(cx);

        let column = div()
            .debug_selector(|| "fields-end".to_owned())
            .w(px(COLUMN))
            .flex_none()
            .pt(px(if self.first && !self.is_lake() {
                40.
            } else {
                28.
            }))
            .pb(px(S1))
            .flex()
            .flex_col()
            .gap(px(GROUP))
            .child(self.heading(palette))
            .map(|d| match &self.heading {
                // Another environment of a saved database: the engine is
                // its database's, and which environment comes first.
                Some(_) => d.child(self.environment_row(palette, cx)),
                None => d.child(self.engines(palette, cx)),
            })
            .child(self.card(palette, cx))
            // Which one it is an environment of was settled above the form.
            .when(self.filled(cx) && self.heading.is_none(), |d| {
                d.child(self.save_as(palette, cx))
            });
        // Under the fields, and always in view however many there are: how a
        // try went is said where it was pressed.
        let foot = div()
            .w(px(COLUMN))
            .flex_none()
            .pt(px(S4))
            .pb(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            // However much a server says, the fields keep most of the room.
            .children(self.steps(palette).map(|steps| {
                div()
                    .id("connect-steps")
                    .max_h(window.viewport_size().height * 0.4)
                    .overflow_y_scroll()
                    .child(steps)
            }))
            .child(self.foot(palette, cx));
        div()
            .id("connect-form")
            .key_context(CONTEXT)
            .on_action(cx.listener(|form, _: &CloseForm, _, cx| {
                // A picker closes first; then the form, where there is
                // something behind it.
                if form.menu.is_some() {
                    form.close_menu(cx);
                } else if !form.first {
                    cx.emit(FormEvent::Cancelled);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .id("connect-fields")
                    .w_full()
                    .flex_initial()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    // As tall as its fields: stretched to the window's
                    // height, there would be nothing to scroll.
                    .items_start()
                    .justify_center()
                    .child(column),
            )
            .child(self.edge(palette))
            .child(foot)
    }
}

impl Form {
    /// The line over what is always in view, while there are fields under it
    /// to scroll to.
    fn edge(&self, palette: &Palette) -> impl IntoElement + use<> {
        // A handle is a cheap reference.
        let scroll = self.scroll.clone();
        let line = rgb(palette.line);
        // Drawn after the fields are laid out, so it is never a frame late.
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if scroll.max_offset().y + scroll.offset().y > px(1.) {
                    window.paint_quad(gpui::fill(bounds, line));
                }
            },
        )
        .w(px(COLUMN))
        .h(px(1.))
        .flex_none()
    }

    fn heading(&self, palette: &Palette) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            // Said once, as someone arrives.
            .when(self.first, |d| {
                d.child(div().pb(px(S3)).child(mark(40., palette)))
            })
            .child(div().heading().child(
                // A cheap reference to the text.
                self.heading.clone().unwrap_or_else(|| self.title().into()),
            ))
            .when(self.first, |d| {
                d.child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child("Pick what it runs on. Nothing is saved until it connects."),
                )
            })
    }

    /// The engines in a row: the ones this build connects to, then the
    /// ones on their way.
    fn engines(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let chip = |at: usize, engine: Engine, on: bool| {
            div()
                .id(("engine", at))
                .h(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .pl(px(S2))
                .pr(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .when(on, |d| {
                    d.border_color(rgb(palette.accent))
                        .bg(rgb(palette.dock))
                        .medium()
                })
                .when(!on, |d| {
                    d.border_color(rgb(palette.border))
                        .bg(rgb(palette.work))
                        .hover(|s| s.bg(rgb(palette.hover)))
                })
                .child(super::engine_mark(engine, 18., palette))
                .child(engine.display_name())
        };
        let ready = Engine::ALL.into_iter().enumerate().map(|(at, engine)| {
            let on = engine == self.engine;
            chip(at, engine, on).on_click(cx.listener(move |form, _, _, cx| {
                form.pick_engine(engine, cx);
            }))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(TIGHT))
            .children(ready)
    }

    /// The card: a tab for each way in, and everything that one asks for.
    fn card(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let card = div()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.work));
        let body = div().p(px(CARD_PAD)).flex().flex_col().gap(px(INSIDE));
        if self.engine.takes_token() {
            return card.child(self.token_part(body, palette, cx));
        }
        if self.is_one_place() {
            // One thing to say, so no ways to choose from.
            return card.child(self.file_part(body, palette, cx));
        }
        let tab = |which: Tab, name: &'static str| {
            let on = self.tab == which;
            div()
                .id(name)
                .h(px(40.))
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .border_b_2()
                .cursor_pointer()
                .when(on, |d| d.border_color(rgb(palette.accent)).medium())
                .when(!on, |d| {
                    d.border_color(gpui::transparent_black())
                        .text_color(rgb(palette.muted))
                        .hover(|s| s.text_color(rgb(palette.work_text)))
                })
                .child(name)
                .on_click(cx.listener(move |form, _, window, cx| {
                    form.tab = which;
                    form.focus(window, cx);
                    cx.notify();
                }))
        };
        let tabs = div()
            .h(px(40.))
            .flex()
            .gap(px(GROUP))
            .px(px(CARD_PAD))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(tab(
                Tab::Url,
                if self.is_lake() {
                    "Paste an address"
                } else {
                    "Paste a URL"
                },
            ))
            .child(tab(Tab::Details, "Fill it in"));
        let fields = match self.tab {
            Tab::Url => self.url_tab(body, palette, cx),
            Tab::Details => self.details_tab(body, palette, cx),
        };
        card.child(tabs).child(fields)
    }

    /// A URL, read into its parts as it is typed, and the password.
    fn url_tab(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let empty = self.url.read(cx).text().trim().is_empty();
        let (called, hint) = if self.is_lake() {
            (
                "Lake address",
                "What follows ATTACH: the ducklake: address, or the whole statement. None at hand? Fill it in.",
            )
        } else {
            (
                "Connection URL",
                "Copy it from your app’s settings or your cloud console. No URL? Fill it in.",
            )
        };
        let body = body.child(labeled(palette, called, None, &self.url, false));
        if empty {
            return body.child(note(palette, hint));
        }
        if let Some(why) = &self.url_problem {
            // A cheap reference to the text.
            return body.child(said(why.clone(), palette.danger));
        }
        let text = |field: &Entity<TextField>| -> SharedString {
            field.read(cx).text().trim().to_owned().into()
        };
        let chip = |name: &'static str, value: SharedString| {
            div()
                .max_w_full()
                .h(px(22.))
                .flex()
                .items_center()
                .gap(px(S1))
                .px(px(S2))
                .rounded(px(RADIUS_SMALL))
                .bg(rgb(palette.hover_side))
                .small()
                .child(div().flex_none().text_color(rgb(palette.muted)).child(name))
                .child(div().min_w_0().truncate().mono().child(value))
        };
        let port = match text(&self.port) {
            port if port.is_empty() => self.engine.default_port().to_string().into(),
            port => port,
        };
        let said = |name, field| {
            let value = text(field);
            (!value.is_empty()).then(|| chip(name, value))
        };
        let parts = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(TIGHT))
            .child(
                div()
                    .small()
                    .mr(px(HAIR))
                    .text_color(rgb(palette.muted))
                    .child("Read as"),
            )
            .map(|d| {
                if self.is_lake() {
                    let parts = self.lake_parts(cx).into_iter();
                    d.children(parts.map(|(name, value)| chip(name, value)))
                } else {
                    d.children(said("host", &self.host))
                        .child(chip("port", port))
                        .children(said("database", &self.database))
                        .children(said("user", &self.user))
                }
            });
        body.child(parts)
            .when(!self.is_file(), |d| {
                let d = d.children(self.left_out_row(palette));
                let d = self.sign_in_part(d, self.password_row(palette, cx), palette, cx);
                self.encryption_part(d, palette, cx)
                    .when(self.is_lake(), |d| d.child(self.schema_row(palette)))
            })
            .map(|d| self.last_part(d, palette, cx))
    }

    /// What the address didn't say, asked for where it was pasted.
    fn left_out_row(&self, palette: &Palette) -> Option<Div> {
        let field = |text, field| (1., labeled(palette, text, None, field, false));
        let database = || field("Database", &self.database);
        let user = || field("User", &self.user);
        match (self.left_out.database, self.left_out.user) {
            (true, true) => Some(row([database(), user()])),
            (true, false) => Some(row([database()])),
            (false, true) => Some(row([user()])),
            (false, false) => None,
        }
    }

    /// The password where the URL is: beside it, whether it is kept.
    pub(super) fn password_row(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let refused = self.password_refused(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(secret_label(self.engine, palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(boxed(&self.password, refused, palette)),
                    )
                    .child(self.remember_box("Remember it", palette, cx)),
            )
            .children(refused.then(|| self.refused_words(palette, cx)))
    }

    fn password_refused(&self, cx: &App) -> bool {
        matches!(
            self.problem(cx),
            Some(ConnectProblem::PasswordRefused | ConnectProblem::PasswordNeeded)
        )
    }

    fn refused_words(&self, palette: &Palette, cx: &App) -> Div {
        let user = self.user.read(cx).text().trim();
        let words = match self.problem(cx) {
            Some(ConnectProblem::PasswordNeeded) if self.engine.takes_token() => {
                "This database wants an auth token.".to_owned()
            }
            _ if self.engine.takes_token() => {
                "The database turned this token down. It may have run out, or be another database’s."
                    .to_owned()
            }
            Some(ConnectProblem::PasswordNeeded) => {
                format!("The server asks {user} for a password.")
            }
            _ => format!("The server turned this password down for {user}."),
        };
        div().small().text_color(rgb(palette.danger)).child(words)
    }

    /// Whether the password is kept once the server accepts it.
    fn remember_box(
        &self,
        words: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id("remember")
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .small()
            .cursor_pointer()
            .child(check_box(
                self.password_from == PasswordFrom::System,
                palette,
            ))
            .child(words)
            .tooltip(tip(
                format!(
                    "Kept in {} once the server accepts it; else asked each time",
                    crate::secrets::STORE_NAME
                ),
                None,
            ))
            .on_click(cx.listener(|form, _, _, cx| {
                form.password_from = match form.password_from {
                    PasswordFrom::System => PasswordFrom::Ask,
                    PasswordFrom::Ask | PasswordFrom::Cloud(_) => PasswordFrom::System,
                };
                form.edited(cx);
            }))
    }

    /// Where it is, what it is called, who signs in, and encryption.
    fn details_tab(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        if !self.is_lake() {
            let body = self.server_fields(body, palette, cx);
            return self.last_part(body, palette, cx);
        }
        let body = body
            .child(part("Catalog", "What lists the lake’s tables", palette))
            .child(self.lists_row(palette, cx));
        let body = if self.is_file() {
            self.catalog_file(body, palette, cx)
        } else {
            self.server_fields(body, palette, cx)
                .child(self.schema_row(palette))
        };
        self.last_part(body, palette, cx)
    }

    /// What both ways in end with: how a lake's files are reached, or what
    /// is on the way to a server.
    fn last_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let line = div().h(px(1.)).bg(rgb(palette.line));
        if self.is_lake() {
            let body =
                body.child(line)
                    .child(part("Files", "Where the lake’s rows are kept", palette));
            return self.files_part(body, palette, cx);
        }
        self.way_part(body.child(line), palette, cx)
    }

    /// Whether it is encrypted and the server verified, on both ways in:
    /// what stops a connection is never on the other one.
    fn encryption_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let mode = segmented(
            palette,
            "encryption",
            [
                (TlsMode::Off, "Off", None),
                (TlsMode::Require, "Required", None),
                (TlsMode::Verify, "Verify the server", None),
            ],
            self.tls,
            cx,
            |form: &mut Self, tls, _, cx| form.pick_tls(tls, cx),
        );
        let encryption = div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Encryption"),
            )
            .child(mode)
            .child(Self::certificates_link(palette, cx));
        body.child(encryption)
            .when(self.certificates, |d| self.certificate_rows(d, palette, cx))
    }

    fn server_fields(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let refused = self.password_refused(cx);
        let password = div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(row([
                (
                    1.,
                    labeled(palette, "Password", None, &self.password, refused),
                ),
                (
                    1.,
                    div()
                        // Level with the field beside it, under its label's room.
                        .pt(px(S6))
                        .child(self.remember_box("Remember it on this Mac", palette, cx))
                        .into_any_element(),
                ),
            ]))
            .children(refused.then(|| self.refused_words(palette, cx)));
        let body = body
            .child(row([
                (
                    3.,
                    labeled(
                        palette,
                        "Host",
                        Some(self.via().host_hint()),
                        &self.host,
                        false,
                    ),
                ),
                (1., labeled(palette, "Port", None, &self.port, false)),
            ]))
            .child(row([
                (
                    1.,
                    labeled(palette, "Database", None, &self.database, false),
                ),
                (1., labeled(palette, "User", None, &self.user, false)),
            ]));
        let body = self.sign_in_part(body, password, palette, cx);
        self.encryption_part(body, palette, cx)
    }

    fn certificates_link(palette: &Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        link("certificates", "Certificates…", palette).on_click(cx.listener(|form, _, _, cx| {
            form.certificates = !form.certificates;
            cx.notify();
        }))
    }

    /// The files encryption may want, each chosen and copied in.
    fn certificate_rows(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        body.child(self.file_row(
                Row::Ca,
                "The server’s CA certificate",
                self.ca.as_ref().map(|file| &*file.name),
                "Choose file…",
                palette,
                cx,
            ))
            .when(!self.is_lake(), |d| d.child(self.file_row(
                Row::Client,
                "A client certificate and its key",
                self.client.as_ref().map(|client| &*client.cert.name),
                "Choose files…",
                palette,
                cx,
            )))
            .child(note(
                palette,
                if self.is_lake() {
                    "For a server whose certificate this Mac doesn’t already trust. It is copied into Sequelizer."
                } else {
                    "A CA certificate is for a server whose certificate this Mac doesn’t already trust; a client certificate only if the server asks for one. Both are copied into Sequelizer."
                },
            ))
    }

    /// A file's row: what it is for, the file kept, and the way to choose
    /// one; what was wrong with the last one chosen, under it.
    fn file_row(
        &self,
        row: Row,
        what: &'static str,
        kept: Option<&str>,
        choose: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let (choose_id, remove_id) = match row {
            Row::Ca => ("choose-ca", "remove-ca"),
            Row::Client => ("choose-client", "remove-client"),
            Row::Key => ("choose-key", "remove-key"),
        };
        let file: AnyElement = match kept {
            Some(name) => div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(kept_chip(name, palette))
                .child(
                    link(remove_id, "Remove", palette)
                        .on_click(cx.listener(move |form, _, _, cx| form.remove_file(row, cx))),
                )
                .into_any_element(),
            None => div()
                .small()
                .text_color(rgb(palette.muted))
                .child("None")
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().w(px(210.)).flex_none().small().child(what))
                    .child(div().flex_1().min_w_0().child(file))
                    .child(
                        Button::new(choose_id, choose)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(move |_, _, _, cx| Self::choose(row, cx))),
                    ),
            )
            .children(self.problem_on(row, palette))
    }

    /// What was wrong with the file last chosen for `row`.
    fn problem_on(&self, row: Row, palette: &Palette) -> Option<Div> {
        let (on, why) = self.file_problem.as_ref()?;
        // Shown text is owned by the element.
        (*on == row).then(|| said(why.to_string().into(), palette.danger))
    }

    /// The bastion in front of the database, and how it is signed in to.
    pub(super) fn bastion_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let way = match self.key {
            Key::Agent => Signs::Agent,
            Key::File(_) | Key::Kept { .. } => Signs::File,
            Key::Password => Signs::Password,
        };
        let key = segmented(
            palette,
            "ssh-key",
            [
                (Signs::Agent, "ssh-agent", None),
                (Signs::File, "Key file…", None),
                (Signs::Password, "Password", None),
            ],
            way,
            cx,
            |form: &mut Self, way, _, cx| match way {
                Signs::Agent => form.remove_file(Row::Key, cx),
                Signs::File => Self::choose(Row::Key, cx),
                Signs::Password => form.ssh_by_password(cx),
            },
        );
        let password = (way == Signs::Password).then(|| {
            let field = labeled(palette, "SSH password", None, &self.ssh_passphrase, false);
            row([(1., field)])
        });
        let chosen = match &self.key {
            Key::Agent | Key::Password => None,
            Key::File(path) => Some((&**path, "read from where it is")),
            Key::Kept { name, .. } => Some((&**name, "copied into Sequelizer")),
        };
        body.child(note(
            palette,
            "The database’s own host and port are then as the bastion sees them.",
        ))
        .child(row([
            (3., labeled(palette, "Bastion", None, &self.bastion, false)),
            (
                1.,
                labeled(palette, "Port", None, &self.bastion_port, false),
            ),
        ]))
        .child(row([
            (
                1.,
                labeled(palette, "SSH user", None, &self.ssh_user, false),
            ),
            (
                1.,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(TIGHT))
                    .child(label(palette, "Sign in with", None))
                    .child(div().flex().child(key))
                    .into_any_element(),
            ),
        ]))
        .children(chosen.map(|(name, how)| {
            row([
                (
                    1.,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(TIGHT))
                        .child(label(palette, "Key file", Some(how)))
                        .child(div().flex().child(kept_chip(name, palette)))
                        .into_any_element(),
                ),
                (
                    1.,
                    labeled(
                        palette,
                        "Passphrase",
                        Some("if it has one"),
                        &self.ssh_passphrase,
                        false,
                    ),
                ),
            ])
        }))
        .children(password)
        .children(self.problem_on(Row::Key, palette))
        .children((way != Signs::Password).then(|| self.jump_part(palette, cx)))
    }

    /// Which environment this is, asked first when one is added to a
    /// saved database: the person's environments as chips, the one picked
    /// ringed, and New… to find or add another. Nothing below asks again.
    fn environment_row(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let chips = self.environments.iter().map(|environment| {
            let id = environment.id;
            let on = id == self.environment.id;
            div()
                .id(("add-as", u64::try_from(id).unwrap_or_default()))
                .h(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .px(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .bg(rgb(if on { palette.dock } else { palette.work }))
                .when(on, Type::medium)
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .child(dot(palette.hue(environment.hue), 8.))
                .child(SharedString::from(environment.name.to_string()))
                .on_click(cx.listener(move |form, _, _, cx| form.pick_environment(id, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(label(palette, "Which environment is it?", None))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(TIGHT))
                    .children(chips)
                    .child(
                        div()
                            .relative()
                            .child(
                                Button::new("add-as-new", "New…")
                                    .kind(Kind::Quiet)
                                    .icon(Icon::Plus)
                                    .render(palette)
                                    .on_click(cx.listener(|form, event, window, cx| {
                                        form.press_menu(
                                            super::form::Menu::Environment,
                                            event,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .children((self.menu == Some(super::form::Menu::Environment)).then(
                                || {
                                    // Under its button: it sits near the top of the page.
                                    div().absolute().top_full().left_0().child(gpui::deferred(
                                        gpui::anchored().child(
                                            div()
                                                .pt(px(S1))
                                                .child(self.environment_menu(palette, cx)),
                                        ),
                                    ))
                                },
                            )),
                    ),
            )
            .child(note(palette, self.joining_words(cx)))
    }

    /// The steps, while it connects and after a try that failed.
    fn steps(&self, palette: &Palette) -> Option<AnyElement> {
        match &self.state {
            State::Connecting { who, .. } => {
                Some(steps::connecting(who, palette).into_any_element())
            }
            // An entity handle is a cheap reference.
            State::Checked { check, .. } => Some(check.clone().into_any_element()),
            State::Idle | State::NotSaved(_) | State::Invalid(_) => None,
        }
    }

    /// Back to what was typed, after a try that failed: to the field that
    /// was wrong, where one was.
    fn edit_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tab, field) = match self.problem(cx) {
            // On either way in.
            Some(ConnectProblem::PasswordRefused | ConnectProblem::PasswordNeeded) => {
                (self.tab, Some(&self.password))
            }
            Some(ConnectProblem::NoSuchDatabase) if !self.is_one_place() => {
                (Tab::Details, Some(&self.database))
            }
            _ => (Tab::Details, None),
        };
        let field = field.map(|field| field.read(cx).focus_handle(cx));
        self.tab = tab;
        match field {
            Some(field) => window.focus(&field, cx),
            None => self.focus(window, cx),
        }
        cx.notify();
    }

    /// What Connect will do, or what it still waits for.
    fn what_happens(&self, cx: &App) -> SharedString {
        if let Some(wanting) = self.wanting(cx) {
            return String::from(wanting).into();
        }
        match (self.editing.is_some(), self.is_lake()) {
            (true, false) if self.engine.is_file() => "Saved again once it opens.",
            (false, false) if self.engine.is_file() => "Saved once it opens.",
            (true, false) => "Saved again once the server accepts it.",
            (false, false) => "Saved once the server accepts it.",
            (true, true) => "Saved again once the lake opens.",
            (false, true) => "Saved once the lake opens.",
        }
        .into()
    }

    /// What happens on Connect, and the way forward.
    fn foot(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let connecting = matches!(self.state, State::Connecting { .. });
        let checking = match &self.state {
            State::Checked { check, .. } => check.read(cx).running(),
            _ => false,
        };
        let failed = matches!(self.state, State::Checked { test: false, .. }) && !checking;
        let busy = connecting || checking;
        let has_instead = match &self.state {
            State::Checked { check, .. } => check.read(cx).has_instead(),
            _ => false,
        };
        let (footnote, ink): (SharedString, u32) = match &self.state {
            State::Connecting { .. } => ("".into(), palette.muted),
            State::Checked { test: false, .. } => ("Nothing was saved.".into(), palette.muted),
            // Shown text is owned by the element.
            State::NotSaved(why) => (why.to_string().into(), palette.warning),
            State::Invalid(why) => (why.to_string().into(), palette.danger),
            State::Idle | State::Checked { test: true, .. } => {
                (self.what_happens(cx), palette.muted)
            }
        };
        let primary = if connecting {
            "Connecting…"
        } else if failed {
            "Try again"
        } else {
            "Connect"
        };
        let ready = self.filled(cx) && !busy;
        let no_lake = failed && !has_instead && self.problem(cx) == Some(ConnectProblem::NoLake);
        let secondary = if no_lake {
            Button::new("make-new-lake", "Make a new lake…")
                .render(palette)
                .on_click(cx.listener(|form, _, window, cx| {
                    form.make_new_lake(cx);
                    form.focus(window, cx);
                }))
        } else if failed && self.problem(cx) == Some(ConnectProblem::NoFile) {
            Button::new("make-new-file", self.make_file_words())
                .render(palette)
                .on_click(cx.listener(|form, _, _, cx| {
                    form.make_new_file(cx);
                    form.connect(cx);
                }))
        } else if failed && self.engine.is_file() {
            Button::new("choose-another", "Choose another…")
                .render(palette)
                .on_click(cx.listener(|_, _, _, cx| Self::choose_database(cx)))
        } else if failed {
            Button::new("edit-details", "Edit details")
                .render(palette)
                .on_click(cx.listener(|form, _, window, cx| form.edit_details(window, cx)))
        } else {
            Button::new("test", "Test")
                .disabled(!ready)
                .render(palette)
                .when(ready, |d| {
                    d.on_click(cx.listener(|form, _, _, cx| form.test(cx)))
                })
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .small()
                    .text_color(rgb(ink))
                    .child(footnote),
            )
            .when(self.editing.is_some(), |d| {
                d.child(
                    Button::new("cancel", "Cancel")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                )
            })
            .when(!connecting, |d| d.child(secondary))
            .child(
                Button::new("connect", primary)
                    .kind(if has_instead {
                        Kind::Secondary
                    } else {
                        Kind::Primary
                    })
                    .disabled(!ready)
                    .render(palette)
                    .when(ready, |d| {
                        d.on_click(cx.listener(|form, _, _, cx| form.connect(cx)))
                    }),
            )
    }
}

/// A field's name, over it; `aside` a quieter word after it.
/// A part of the form's own heading, and what it is for.
pub(super) fn part(name: &'static str, what: &'static str, palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .child(div().semibold().child(name))
        .child(div().small().text_color(rgb(palette.muted)).child(what))
}

pub(super) fn label(palette: &Palette, text: &'static str, aside: Option<&'static str>) -> Div {
    div()
        .flex()
        .gap(px(S1))
        .small()
        .text_color(rgb(palette.muted))
        .child(text)
        .children(aside.map(|aside| div().opacity(0.8).child(format!("· {aside}"))))
}

/// A field in the room a red edge takes, so marking it moves nothing.
fn boxed(field: &Entity<TextField>, wrong: bool, palette: &Palette) -> Div {
    div()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(if wrong {
            rgb(palette.danger).into()
        } else {
            gpui::transparent_black()
        })
        // An entity handle is a cheap reference.
        .child(field.clone())
}

pub(super) fn labeled(
    palette: &Palette,
    text: &'static str,
    aside: Option<&'static str>,
    field: &Entity<TextField>,
    wrong: bool,
) -> AnyElement {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .child(label(palette, text, aside))
        .child(boxed(field, wrong, palette))
        .into_any_element()
}

/// Side by side, each taking its share of the width.
pub(super) fn row<const N: usize>(cells: [(f32, AnyElement); N]) -> Div {
    let total: f32 = cells.iter().map(|(share, _)| share).sum();
    div()
        .w_full()
        .flex()
        .children(
            cells
                .into_iter()
                .enumerate()
                .map(move |(index, (share, cell))| {
                    // Exactly its share of the row; the space between is the
                    // cell's own padding, inside that share.
                    div()
                        .flex_none()
                        .w(gpui::relative(share / total))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .when(index + 1 < N, |d| d.pr(px(S3)))
                        .child(cell)
                }),
        )
}

/// A sentence under a group: what a choice means.
pub(super) fn note(palette: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        // A flex column, so the text is stretched to the note's width and
        // wraps inside it.
        .flex()
        .flex_col()
        .small()
        .text_color(rgb(palette.muted))
        .child(text.into())
}

/// Something that went wrong, said where it did.
fn said(text: SharedString, color: u32) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(TIGHT))
        .small()
        .text_color(rgb(color))
        .child(
            div()
                .pt(px(HAIR))
                .child(icon(Icon::Alert, ICON_SMALL, color)),
        )
        .child(div().flex_1().min_w_0().child(text))
}

/// Words pressed like a link.
fn link(id: &'static str, text: &'static str, palette: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .small()
        .cursor_pointer()
        .text_color(rgb(palette.accent))
        .hover(|s| s.opacity(0.8))
        .child(text)
}

/// A file copied in, by its name.
fn kept_chip(name: &str, palette: &Palette) -> Div {
    div()
        .h(px(28.))
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .small()
        .child(icon(Icon::File, ICON_SMALL, palette.muted))
        // Shown text is owned by the element.
        .child(
            div()
                .mono()
                .truncate()
                .child(SharedString::from(name.to_owned())),
        )
}

/// A box ticked or not.
pub(super) fn check_box(on: bool, palette: &Palette) -> Div {
    div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SMALL))
        .border_1()
        .border_color(rgb(if on { palette.accent } else { palette.strong }))
        .when(on, |d| {
            d.bg(rgb(palette.accent))
                .child(icon(Icon::Check, 10., palette.on_accent))
        })
}
