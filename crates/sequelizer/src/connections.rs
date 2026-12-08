//! The connection screen, from the design's `NewConn` and `ConnTest` boards:
//! where the database is, what it is called, what it is for, a test, and
//! Save & connect. Words fit every engine; the engine's own name and
//! oldest supported version come from `sequelizer-engine`.
//!
//! Passwords go from the field to the IO thread and into the Keychain
//! only after the server accepts them. The store never sees one.

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Stateful, Styled, Subscription, Task, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, ConnectProblem, Engine, Environment, TlsMode};
use sequelizer_store::{ConnectionSettings, SavedConnection};

use crate::assets::Icon;
use crate::db::{self, Connection, Password, Target, Tested};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS, RADIUS_LARGE, S2, S3, S6, TABS};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, button_shadow, dot, icon};
use crate::units;

/// What the screen tells the shell.
pub enum FormEvent {
    /// Closed without saving.
    Cancelled,
    /// Saved, and the connection is open.
    Opened {
        saved: SavedConnection,
        connection: Box<Connection>,
    },
    /// Saved without connecting.
    Saved(SavedConnection),
    /// The saved connection was forgotten, password and all.
    Forgotten(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    HostAndPort,
    Url,
}

/// Where the screen is: idle, busy, or showing what the last try found.
enum State {
    Idle,
    Busy {
        what: &'static str,
        _task: Task<()>,
    },
    Tested(Tested),
    Failed {
        problem: ConnectProblem,
        message: Box<str>,
    },
    /// The form cannot be used as it is, and this says why.
    Invalid(Box<str>),
}

pub struct ConnectionForm {
    appearance: Appearance,
    engine: Engine,
    /// The saved connection being edited, if any.
    editing: Option<SavedConnection>,
    reach: Reach,
    name: Entity<TextField>,
    host: Entity<TextField>,
    port: Entity<TextField>,
    database: Entity<TextField>,
    user: Entity<TextField>,
    password: Entity<TextField>,
    url: Entity<TextField>,
    /// What the URL was read as, or why it could not be.
    url_note: Option<Result<Box<str>, Box<str>>>,
    tls: TlsMode,
    environment: Environment,
    state: State,
    _fields: Vec<Subscription>,
}

/// The settings as typed, owned so they can go to the store's thread.
struct Typed {
    name: Box<str>,
    host: Box<str>,
    port: u16,
    database: Box<str>,
    user: Box<str>,
    tls: TlsMode,
    environment: Environment,
    ai_access: AiAccess,
}

impl Typed {
    const fn settings(&self, engine: Engine) -> ConnectionSettings<'_> {
        ConnectionSettings {
            name: &self.name,
            engine,
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
            tls: self.tls,
            environment: self.environment,
            ai_access: self.ai_access,
        }
    }

    fn target(&self) -> Target {
        // The target travels to the IO thread on its own.
        Target {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            tls: self.tls.into(),
        }
    }

    fn saved(self, id: i64, engine: Engine) -> SavedConnection {
        SavedConnection {
            id,
            name: self.name,
            engine,
            host: self.host,
            port: self.port,
            database: self.database,
            user: self.user,
            tls: self.tls,
            environment: self.environment,
            ai_access: self.ai_access,
            last_used_at: None,
        }
    }
}

impl EventEmitter<FormEvent> for ConnectionForm {}

impl Focusable for ConnectionForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.host.read(cx).focus_handle(cx)
    }
}

impl std::fmt::Debug for ConnectionForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionForm")
            .field("editing", &self.editing.as_ref().map(|s| s.id))
            .finish_non_exhaustive()
    }
}

impl ConnectionForm {
    /// A form for a new connection, or for editing `editing`.
    pub fn new(
        editing: Option<SavedConnection>,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let engine = editing.as_ref().map_or(Engine::Postgres, |s| s.engine);
        let field = |text: &str, placeholder: &str, cx: &mut Context<Self>| {
            // The placeholder is a short constant, copied into the field.
            let placeholder = SharedString::from(placeholder.to_owned());
            cx.new(|cx| {
                let mut field = TextField::new(text, cx).with_placeholder(placeholder);
                field.set_appearance(appearance, cx);
                field
            })
        };
        let saved = editing.as_ref();
        let port = saved
            .map_or_else(|| engine.default_port(), |s| s.port)
            .to_string();
        let name = field(saved.map_or("", |s| &s.name), "", cx);
        let host = field(saved.map_or("", |s| &s.host), "db.example.internal", cx);
        let port = field(&port, "", cx);
        let database = field(saved.map_or("", |s| &s.database), "", cx);
        let user = field(saved.map_or("", |s| &s.user), "", cx);
        let password_hint = if saved.is_some() {
            "Unchanged: stored in the Keychain"
        } else {
            "Stored in the macOS Keychain"
        };
        let password = cx.new(|cx| {
            let mut field = TextField::new("", cx)
                .secret()
                .with_placeholder(password_hint);
            field.set_appearance(appearance, cx);
            field
        });
        let url = cx.new(|cx| {
            let mut field = TextField::new("", cx)
                .mono()
                .with_placeholder("postgres://user@host:5432/database?sslmode=verify-full");
            field.set_appearance(appearance, cx);
            field
        });

        let mut subscriptions: Vec<Subscription> =
            [&name, &host, &port, &database, &user, &password]
                .into_iter()
                .map(|field| {
                    cx.subscribe(field, |form, _, event: &FieldEvent, cx| match event {
                        FieldEvent::Changed => form.edited(cx),
                        FieldEvent::Submit => form.save_and_connect(cx),
                    })
                })
                .collect();
        subscriptions.push(
            cx.subscribe(&url, |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => form.read_url(cx),
                FieldEvent::Submit => form.save_and_connect(cx),
            }),
        );

        Self {
            appearance,
            engine,
            tls: saved.map_or_else(TlsMode::default, |s| s.tls),
            environment: saved.map_or(Environment::Development, |s| s.environment),
            editing,
            reach: Reach::HostAndPort,
            name,
            host,
            port,
            database,
            user,
            password,
            url,
            url_note: None,
            state: State::Idle,
            _fields: subscriptions,
        }
    }

    /// `SEQUELIZER_DEV_OPEN` and `SEQUELIZER_DEV_PRESS`: types `url` into
    /// the URL tab and presses a button, so the screen's real paths can be
    /// driven without a mouse. For development, never in normal use.
    pub fn drive(&mut self, url: &str, press: Option<&str>, cx: &mut Context<Self>) {
        self.reach = Reach::Url;
        self.url.update(cx, |field, cx| field.set_text(url, cx));
        // The field's change event arrives after this update; read now so
        // the button below sees the filled fields.
        self.read_url(cx);
        match press {
            Some("test") => self.test(cx),
            Some("save") => self.save(false, cx),
            Some("connect") => self.save_and_connect(cx),
            _ => {}
        }
    }

    /// Puts the cursor in the first field.
    pub fn focus(&self, window: &mut Window, cx: &App) {
        let first = match self.reach {
            Reach::HostAndPort => &self.host,
            Reach::Url => &self.url,
        };
        first.read(cx).focus_handle(cx).focus(window);
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        for field in [
            &self.name,
            &self.host,
            &self.port,
            &self.database,
            &self.user,
            &self.password,
            &self.url,
        ] {
            field.update(cx, |f, cx| f.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// Anything typed makes the last result stale.
    fn edited(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Idle | State::Busy { .. }) {
            self.state = State::Idle;
            cx.notify();
        }
    }

    /// Reads the URL as it is typed and fills the other fields from it, so
    /// switching to Host & port shows what it said.
    fn read_url(&mut self, cx: &mut Context<Self>) {
        // Copied: the fields below are updated while it is read.
        let text: Box<str> = self.url.read(cx).text().into();
        if text.trim().is_empty() {
            self.url_note = None;
            cx.notify();
            return;
        }
        match db::parse_url(self.engine, &text) {
            Ok(url) => {
                let mut read = Vec::new();
                if let Some(host) = &url.host {
                    self.host.update(cx, |f, cx| f.set_text(host, cx));
                    read.push(format!("host {host}"));
                }
                if let Some(port) = url.port {
                    self.port
                        .update(cx, |f, cx| f.set_text(&port.to_string(), cx));
                }
                if let Some(database) = &url.database {
                    self.database.update(cx, |f, cx| f.set_text(database, cx));
                    read.push(format!("database {database}"));
                }
                if let Some(user) = &url.user {
                    self.user.update(cx, |f, cx| f.set_text(user, cx));
                    read.push(format!("user {user}"));
                }
                if let Some(tls) = url.tls {
                    self.tls = tls;
                }
                read.push(format!("TLS {}", self.tls.display_name().to_lowercase()));
                if let Some(password) = &url.password {
                    self.password.update(cx, |f, cx| f.set_text(password, cx));
                    read.push(
                        "a password, which goes to the Keychain and is not saved with the rest"
                            .into(),
                    );
                }
                self.url_note = Some(Ok(read.join(" · ").into()));
            }
            Err(error) => self.url_note = Some(Err(error.to_string().into())),
        }
        self.edited(cx);
        cx.notify();
    }

    /// The form as settings, or why it cannot be used yet.
    fn typed(&self, cx: &App) -> Result<Typed, Box<str>> {
        let text = |field: &Entity<TextField>| -> Box<str> { field.read(cx).text().trim().into() };
        let (host, database, user) = (text(&self.host), text(&self.database), text(&self.user));
        let missing: Vec<&str> = [("host", &host), ("database", &database), ("user", &user)]
            .into_iter()
            .filter(|(_, value)| value.is_empty())
            .map(|(what, _)| what)
            .collect();
        if !missing.is_empty() {
            return Err(format!("Fill in the {}.", missing.join(", ")).into());
        }
        let port_text = text(&self.port);
        let port = if port_text.is_empty() {
            self.engine.default_port()
        } else {
            port_text
                .parse()
                .map_err(|_| format!("The port is a number from 1 to 65535, not {port_text:?}."))?
        };
        let name = text(&self.name);
        let name = if name.is_empty() {
            format!("{database} on {host}").into()
        } else {
            name
        };
        // Moving a connection to another environment starts its assistant
        // access again from that environment's default.
        let ai_access = self
            .editing
            .as_ref()
            .filter(|saved| saved.environment == self.environment)
            .map_or_else(
                || AiAccess::default_for(self.environment),
                |saved| saved.ai_access,
            );
        Ok(Typed {
            name,
            host,
            port,
            database,
            user,
            tls: self.tls,
            environment: self.environment,
            ai_access,
        })
    }

    /// The password to try: what was typed, else the stored one when
    /// editing, else none.
    fn password(&self, remember_as: Option<i64>, cx: &App) -> Password {
        let typed = self.password.read(cx).text();
        match (typed.is_empty(), remember_as, &self.editing) {
            (false, Some(id), _) => Password::Remember {
                account: db::account_for(id),
                password: typed.into(),
            },
            (false, None, _) => Password::Given(typed.into()),
            (true, _, Some(saved)) => Password::Keychain(db::account_for(saved.id)),
            (true, _, None) => Password::None,
        }
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let typed = match self.typed(cx) {
            Ok(typed) => typed,
            Err(why) => return self.invalid(why, cx),
        };
        let testing = db::test(cx.global::<Io>(), typed.target(), self.password(None, cx));
        let task = cx.spawn(async move |form, cx| {
            let result = testing.await;
            form.update(cx, |form, cx| {
                form.state = match result {
                    Ok(tested) => State::Tested(tested),
                    Err(error) => State::Failed {
                        problem: error.connect_problem(),
                        message: error.to_string().into(),
                    },
                };
                cx.notify();
            })
            .ok();
        });
        self.state = State::Busy {
            what: "Testing…",
            _task: task,
        };
        cx.notify();
    }

    /// Saves, then connects with what was typed. The password is stored
    /// only once the server accepts it. If connecting fails the settings
    /// stay saved, and the form stays open to fix them.
    fn save_and_connect(&mut self, cx: &mut Context<Self>) {
        self.save(true, cx);
    }

    fn save(&mut self, connect: bool, cx: &mut Context<Self>) {
        if matches!(self.state, State::Busy { .. }) {
            return;
        }
        let typed = match self.typed(cx) {
            Ok(typed) => typed,
            Err(why) => return self.invalid(why, cx),
        };
        let engine = self.engine;
        let id = self.editing.as_ref().map(|saved| saved.id);
        let typed_password: Option<Box<str>> = {
            let text = self.password.read(cx).text();
            // Copied once to reach the IO thread; dropped after connecting.
            (!text.is_empty()).then(|| text.into())
        };
        let task = cx.spawn(async move |form, cx| {
            let saving = cx.update(|cx| {
                // The settings are owned by the job on the store's thread.
                let local = cx.global::<Local>();
                local.ask(move |store| {
                    store
                        .save_connection(id, &typed.settings(engine))
                        .map(|id| (id, typed))
                })
            });
            let Ok(saving) = saving else { return };
            let saved = match saving.await {
                Some(Ok((id, typed))) => typed.saved(id, engine),
                Some(Err(error)) => {
                    form.update(cx, |form, cx| form.invalid(error.to_string().into(), cx))
                        .ok();
                    return;
                }
                None => {
                    let why =
                        "Sequelizer's own file is not available, so connections cannot be saved.";
                    form.update(cx, |form, cx| form.invalid(why.into(), cx))
                        .ok();
                    return;
                }
            };
            if !connect {
                form.update(cx, |_, cx| cx.emit(FormEvent::Saved(saved)))
                    .ok();
                return;
            }
            let password = match typed_password {
                Some(password) => Password::Remember {
                    account: db::account_for(saved.id),
                    password,
                },
                None => Password::Keychain(db::account_for(saved.id)),
            };
            let opening = cx.update(|cx| {
                // The target travels to the IO thread on its own.
                let target = Target {
                    host: saved.host.clone(),
                    port: saved.port,
                    user: saved.user.clone(),
                    database: saved.database.clone(),
                    tls: saved.tls.into(),
                };
                Connection::open(cx.global::<Io>(), target, password)
            });
            let Ok(opening) = opening else { return };
            let opened = opening.await;
            form.update(cx, |form, cx| match opened {
                Ok(connection) => {
                    let id = saved.id;
                    cx.global::<Local>().send(move |store| {
                        // Only the order of the list depends on it.
                        store.connection_used(id).ok();
                    });
                    cx.emit(FormEvent::Opened {
                        saved,
                        connection: Box::new(connection),
                    });
                }
                Err(error) => {
                    // Saved: a retry edits it rather than adding another.
                    form.editing = Some(saved);
                    form.state = State::Failed {
                        problem: error.connect_problem(),
                        message: error.to_string().into(),
                    };
                    cx.notify();
                }
            })
            .ok();
        });
        self.state = State::Busy {
            what: if connect {
                "Connecting…"
            } else {
                "Saving…"
            },
            _task: task,
        };
        cx.notify();
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = &self.editing else { return };
        let id = saved.id;
        let forgetting = db::forget_password(cx.global::<Io>(), db::account_for(id));
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_connection(id));
        let task = cx.spawn(async move |form, cx| {
            let (password, removed) = (forgetting.await, removing.await);
            form.update(cx, |form, cx| match (password, removed) {
                (Ok(()), Some(Ok(_))) => cx.emit(FormEvent::Forgotten(id)),
                (Err(error), _) => {
                    form.invalid(format!("The Keychain entry stays: {error}").into(), cx);
                }
                (_, Some(Err(error))) => form.invalid(error.to_string().into(), cx),
                (_, None) => form.invalid("Sequelizer's own file is not available.".into(), cx),
            })
            .ok();
        });
        self.state = State::Busy {
            what: "Forgetting…",
            _task: task,
        };
        cx.notify();
    }

    fn invalid(&mut self, why: Box<str>, cx: &mut Context<Self>) {
        self.state = State::Invalid(why);
        cx.notify();
    }
}

/// What to say about a failed connect: a headline and what to try. The
/// words hold for every engine.
fn explain(problem: ConnectProblem) -> (String, &'static str) {
    match problem {
        ConnectProblem::UnknownHost => (
            "The host name wasn’t found".into(),
            "Check how the host is spelled, or whether this Mac needs a VPN to see it.",
        ),
        ConnectProblem::Unreachable => (
            "Nothing answered on that port".into(),
            "The server may be stopped, or the host or port may be wrong, or a firewall refused the connection.",
        ),
        ConnectProblem::TimedOut => (
            "No answer from the server".into(),
            "Usually a firewall or security group between this Mac and the server; the server itself never saw the attempt.",
        ),
        ConnectProblem::Tls => (
            "The secure connection failed".into(),
            "The server’s certificate couldn’t be verified, or the server doesn’t offer TLS. Sequelizer never falls back to an unencrypted connection by itself. Choose a weaker TLS setting only on a network you trust.",
        ),
        ConnectProblem::PasswordNeeded => (
            "This server needs a password".into(),
            "Type it in the Password field. It is kept in the macOS Keychain, never in Sequelizer’s own files.",
        ),
        ConnectProblem::PasswordRefused => (
            "The password was refused".into(),
            "The server checked it and said no. If it was changed recently, type the new one.",
        ),
        ConnectProblem::NotAllowed => (
            "The server doesn’t let this login in".into(),
            "Its access rules have no entry for this address, user and database, or the login can’t sign in. Someone who administers the server can check.",
        ),
        ConnectProblem::NoSuchDatabase => (
            "That database doesn’t exist".into(),
            "The login worked. Check the database’s name.",
        ),
        ConnectProblem::TooOld(unsupported) => (
            format!(
                "{} {} isn’t supported",
                unsupported.engine, unsupported.found
            ),
            "Sequelizer works with the versions still getting security fixes. The connection is saved but won’t open.",
        ),
        ConnectProblem::Other => ("Couldn’t connect".into(), "The server’s message says why."),
    }
}

/// The body's widest: wider than this, lines grow too long to read.
const BODY_MAX: f32 = 1120.;
/// The result card's width beside the form.
const SIDE: f32 = 360.;
/// Space between and inside the cards.
const GAP: f32 = 18.;

impl Render for ConnectionForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let title = if self.editing.is_some() {
            "Edit connection"
        } else {
            "New connection"
        };
        let left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.reach_card(palette, cx))
            .child(self.name_card(palette, cx));
        let right = div()
            .w(px(SIDE))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.result(palette));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.input))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .h(px(TABS))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(S2))
                    .bg(rgb(palette.tabs))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div().flex_1().child(
                            Button::new("back", "Connections")
                                .kind(Kind::Quiet)
                                .icon(Icon::ChevronLeft)
                                .small()
                                .render(palette)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                        ),
                    )
                    .child(div().semibold().child(title))
                    .child(div().flex_1()),
            )
            .child(
                div()
                    .id("form-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(BODY_MAX))
                            .mx_auto()
                            .px(px(28.))
                            .py(px(S6))
                            .flex()
                            .flex_col()
                            .gap(px(GAP))
                            .child(self.engines(palette))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(GAP))
                                    .items_start()
                                    .child(left)
                                    .child(right),
                            ),
                    ),
            )
            .child(self.actions(palette, cx))
    }
}

impl ConnectionForm {
    /// The engines Sequelizer can connect to, the chosen one lit.
    fn engines(&self, palette: &Palette) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .children(Engine::ALL.into_iter().map(|engine| {
                let chosen = engine == self.engine;
                div()
                    .min_w(px(200.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(if chosen {
                        palette.accent
                    } else {
                        palette.strong
                    }))
                    .bg(rgb(if chosen { palette.chip } else { palette.tree }))
                    .child(icon(
                        Icon::Database,
                        20.,
                        if chosen {
                            palette.accent
                        } else {
                            palette.muted
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().semibold().child(engine.display_name()))
                            .child(
                                div()
                                    .caption()
                                    .text_color(rgb(palette.muted))
                                    .child(format!("{} and newer", engine.oldest_supported())),
                            ),
                    )
            }))
    }

    /// How to reach the server: host and port, or a URL read as typed.
    fn reach_card(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let tabs = segmented(
            palette,
            [
                (Reach::HostAndPort, "Host & port", None),
                (Reach::Url, "URL", None),
            ],
            self.reach,
            cx,
            |form, reach, window, cx| {
                form.reach = reach;
                form.focus(window, cx);
                cx.notify();
            },
        );
        let reach = match self.reach {
            Reach::HostAndPort => div()
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(row([
                    (3., labeled(palette, "Host", &self.host)),
                    (1., labeled(palette, "Port", &self.port)),
                ]))
                .child(row([
                    (1., labeled(palette, "Database", &self.database)),
                    (1., labeled(palette, "User", &self.user)),
                ]))
                .child(row([
                    (1., labeled(palette, "Password", &self.password)),
                    (1., self.tls_picker(palette, cx)),
                ]))
                .into_any_element(),
            Reach::Url => {
                let note = match &self.url_note {
                    None => None,
                    Some(Ok(read)) => Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Read as")
                            // Shown text is owned by the element.
                            .child(
                                div()
                                    .text_color(rgb(palette.work_text))
                                    .child(SharedString::from(read.to_string())),
                            )
                            .into_any_element(),
                    ),
                    Some(Err(why)) => Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .small()
                            .text_color(rgb(palette.danger))
                            .child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                            .child(format!("Can’t read this URL: {why}"))
                            .into_any_element(),
                    ),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(labeled(palette, "Connection URL", &self.url))
                    .children(note)
                    .child(note_text(
                        palette,
                        "A password inside the URL goes to the Keychain and is left out of what is saved.",
                    ))
                    .into_any_element()
            }
        };
        card(palette)
            .child(div().title().child("How do you reach it?"))
            .child(div().flex().child(tabs))
            .child(reach)
    }

    /// The name people will know it by, and what it is for.
    fn name_card(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let environment = segmented(
            palette,
            Environment::ALL.map(|e| (e, e.display_name(), Some(palette.environment(e)))),
            self.environment,
            cx,
            |form, environment, _, cx| {
                form.environment = environment;
                form.edited(cx);
                cx.notify();
            },
        );
        let note = if AiAccess::default_for(self.environment) == AiAccess::SuggestOnly {
            "Production is marked in red everywhere, and the assistant starts out only suggesting SQL; it runs nothing."
        } else {
            "The assistant may run reads here, in a read-only session. You can change that for this connection later."
        };
        card(palette)
            .child(div().title().child("Name and environment"))
            .child(labeled(palette, "Name", &self.name))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label(palette, "Environment"))
                    .child(div().flex().child(environment)),
            )
            .child(note_text(palette, note))
    }

    fn tls_picker(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label(palette, "TLS"))
            .child(segmented(
                palette,
                TlsMode::ALL.map(|mode| {
                    (
                        mode,
                        match mode {
                            TlsMode::Verify => "Verify",
                            TlsMode::Require => "Encrypt",
                            TlsMode::Off => "Off",
                        },
                        None,
                    )
                }),
                self.tls,
                cx,
                |form, tls, _, cx| {
                    form.tls = tls;
                    form.edited(cx);
                    cx.notify();
                },
            ))
            .child(note_text(palette, self.tls.display_name()))
            .into_any_element()
    }

    /// The card on the right: what the last test or connect found.
    fn result(&self, palette: &Palette) -> AnyElement {
        let headline = |which: Icon, color: u32, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(which, ICON, color))
                .child(div().title().text_color(rgb(color)).child(text))
        };
        match &self.state {
            State::Idle => card(palette)
                .child(headline(Icon::Database, palette.muted, "Test before saving".into()))
                .child(note_text(
                    palette,
                    "Test connects, reads the server’s version and disconnects. Nothing is stored, the password included.",
                ))
                .into_any_element(),
            State::Busy { what, .. } => card(palette)
                .child(headline(Icon::Play, palette.accent, (*what).to_owned()))
                .child(note_text(palette, "The window stays usable meanwhile."))
                .into_any_element(),
            State::Tested(tested) => card(palette)
                .border_color(rgb(palette.ok))
                .child(headline(
                    Icon::Check,
                    palette.ok,
                    format!("Connected in {}", units::duration(tested.took)),
                ))
                .child(fact(
                    palette,
                    "Server",
                    format!("{} {}", self.engine.display_name(), tested.version),
                ))
                .child(fact(palette, "TLS", self.tls.display_name().to_owned()))
                .into_any_element(),
            State::Failed { problem, message } => {
                let (title, advice) = explain(*problem);
                card(palette)
                    .border_color(rgb(palette.danger))
                    .child(headline(Icon::Alert, palette.danger, title))
                    .child(div().child(advice))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(label(palette, "The server said"))
                            .child(
                                div()
                                    .p(px(10.))
                                    .rounded(px(RADIUS))
                                    .bg(rgb(palette.input))
                                    .border_1()
                                    .border_color(rgb(palette.line))
                                    .mono()
                                    .child(SharedString::from(message.to_string())),
                            ),
                    )
                    .into_any_element()
            }
            State::Invalid(why) => card(palette)
                .border_color(rgb(palette.danger))
                .child(headline(Icon::Alert, palette.danger, "Not ready to connect".into()))
                .child(div().child(SharedString::from(why.to_string())))
                .into_any_element(),
        }
    }

    /// The screen's actions, always in view along its foot: Forget apart on
    /// the left, the way forward on the right.
    fn actions(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let busy = matches!(self.state, State::Busy { .. });
        let act = |button: Button, on_click: fn(&mut Self, &mut Context<Self>)| -> Stateful<Div> {
            button.disabled(busy).render(palette).when(!busy, |d| {
                d.on_click(cx.listener(move |form, _, _, cx| on_click(form, cx)))
            })
        };
        div()
            .h(px(56.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(28.))
            .bg(rgb(palette.work))
            .border_t_1()
            .border_color(rgb(palette.border))
            .when(self.editing.is_some(), |d| {
                d.child(act(
                    Button::new("forget", "Forget connection").kind(Kind::Quiet),
                    Self::forget,
                ))
            })
            .child(div().flex_1())
            .child(
                Button::new("cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
            )
            .child(act(Button::new("test", "Test"), Self::test))
            .child(act(Button::new("save", "Save"), |form, cx| {
                form.save(false, cx);
            }))
            .child(act(
                Button::new("connect", "Save & connect").kind(Kind::Primary),
                Self::save_and_connect,
            ))
    }
}

/// A raised surface holding one group of the form.
fn card(palette: &Palette) -> Div {
    div()
        .p(px(GAP))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .flex()
        .flex_col()
        .gap(px(14.))
}

/// A field's name, over it.
fn label(palette: &Palette, text: &'static str) -> Div {
    div()
        .small()
        .medium()
        .text_color(rgb(palette.muted))
        .child(text)
}

/// A sentence under a group: what a choice means.
fn note_text(palette: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .small()
        .text_color(rgb(palette.muted))
        .child(text.into())
}

/// One fact in the result card: a name and its value.
fn fact(palette: &Palette, name: &'static str, value: String) -> Div {
    div()
        .flex()
        .gap(px(S3))
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(name),
        )
        .child(div().small().child(value))
}

fn labeled(palette: &Palette, text: &'static str, field: &Entity<TextField>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(label(palette, text))
        // An entity handle is a cheap reference.
        .child(field.clone())
        .into_any_element()
}

/// Side by side, each taking its share of the width.
fn row<const N: usize>(cells: [(f32, AnyElement); N]) -> impl IntoElement {
    div()
        .flex()
        .gap(px(S3))
        .children(cells.into_iter().map(|(share, cell)| {
            div()
                .flex_grow()
                .flex_basis(gpui::relative(share / 4.))
                .min_w_0()
                .child(cell)
        }))
}

/// A row of choices, one picked: the picked one is raised on the track.
/// A choice with a colour (an environment) shows it as a dot, and the
/// picked one takes it for its edge and words.
fn segmented<T: Copy + PartialEq + 'static, const N: usize>(
    palette: &Palette,
    choices: [(T, &'static str, Option<u32>); N],
    picked: T,
    cx: &Context<ConnectionForm>,
    on_pick: impl Fn(&mut ConnectionForm, T, &mut Window, &mut Context<ConnectionForm>) + Copy + 'static,
) -> impl IntoElement {
    let muted = palette.muted;
    let strong = palette.work_text;
    div()
        .flex()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.input))
        .children(choices.into_iter().map(|(value, text, color)| {
            let on = value == picked;
            div()
                .id(text)
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .small()
                .medium()
                .when(on, |d| {
                    d.bg(rgb(palette.work))
                        .border_color(rgb(color.unwrap_or(palette.border)))
                        .text_color(rgb(color.unwrap_or(strong)))
                        .shadow(button_shadow(palette))
                })
                .when(!on, |d| {
                    d.border_color(gpui::transparent_black())
                        .text_color(rgb(muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .children(color.map(|color| dot(color, 7.)))
                .child(text)
                .on_click(cx.listener(move |form, _, window, cx| on_pick(form, value, window, cx)))
        }))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{ConnectProblem, Engine, Unsupported, Version};

    use super::explain;

    #[test]
    fn every_problem_has_words_and_an_old_server_names_its_version() {
        let old = Unsupported {
            engine: Engine::Postgres,
            found: Version::new(13, 9),
            oldest: Version::new(14, 0),
        };
        let (headline, _) = explain(ConnectProblem::TooOld(old));
        assert_eq!(headline, "PostgreSQL 13.9 isn’t supported");
        for problem in [
            ConnectProblem::UnknownHost,
            ConnectProblem::Unreachable,
            ConnectProblem::TimedOut,
            ConnectProblem::Tls,
            ConnectProblem::PasswordNeeded,
            ConnectProblem::PasswordRefused,
            ConnectProblem::NotAllowed,
            ConnectProblem::NoSuchDatabase,
            ConnectProblem::Other,
        ] {
            let (headline, advice) = explain(problem);
            assert!(!headline.is_empty() && !advice.is_empty(), "{problem:?}");
        }
    }
}
