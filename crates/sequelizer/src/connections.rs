//! The connection screen, from the design's `NewConn` and `ConnTest` boards:
//! where the database is, what it is called, what it is for, a test, and
//! Save & connect. Words fit every engine; the engine's own name and
//! oldest supported version come from `sequelizer-engine`.
//!
//! Passwords go from the field to the IO thread and into the Keychain
//! only after the server accepts them. The store never sees one.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::{AiAccess, ConnectProblem, Engine, Environment, TlsMode};
use sequelizer_store::{ConnectionSettings, SavedConnection};

use crate::db::{self, Connection, Password, Target, Tested};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::{Appearance, Palette};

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
        let url = field(
            "",
            "postgres://user@host:5432/database?sslmode=verify-full",
            cx,
        );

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

impl Render for ConnectionForm {
    #[expect(
        clippy::too_many_lines,
        reason = "one screen's layout, read top to bottom"
    )]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let busy = matches!(self.state, State::Busy { .. });
        let title = if self.editing.is_some() {
            "Edit connection"
        } else {
            "New connection"
        };

        let engines =
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .children(Engine::ALL.into_iter().map(|engine| {
                    let chosen = engine == self.engine;
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(if chosen {
                            palette.selection
                        } else {
                            palette.border
                        }))
                        .bg(rgb(if chosen { palette.chip } else { palette.input }))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(engine.display_name()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette.muted))
                                .child(format!("{} and newer", engine.oldest_supported())),
                        )
                }));

        let tabs = segmented(
            palette,
            [(Reach::HostAndPort, "Host & port"), (Reach::Url, "URL")],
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
                .gap_3()
                .child(row([
                    (3., labeled(palette, "Host", &self.host)),
                    (1., labeled(palette, "Port", &self.port)),
                ]))
                .child(row([
                    (1., labeled(palette, "Database", &self.database)),
                    (1., labeled(palette, "User", &self.user)),
                ]))
                .child(row([
                    (
                        1.,
                        labeled(
                            palette,
                            "Password · stored in the macOS Keychain",
                            &self.password,
                        ),
                    ),
                    (1., self.tls_picker(palette, cx)),
                ]))
                .into_any_element(),
            Reach::Url => {
                let note = match &self.url_note {
                    None => div().into_any_element(),
                    Some(Ok(read)) => muted(palette, format!("Read as: {read}")).into_any_element(),
                    Some(Err(why)) => div()
                        .text_xs()
                        .text_color(rgb(palette.code.error))
                        .child(format!("Can’t read this URL: {why}"))
                        .into_any_element(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(labeled(palette, "Paste a connection URL", &self.url))
                    .child(note)
                    .child(muted(
                        palette,
                        "A password inside the URL is moved to the Keychain and removed from what is saved.",
                    ))
                    .into_any_element()
            }
        };

        let environment = segmented(
            palette,
            Environment::ALL.map(|e| (e, e.display_name())),
            self.environment,
            cx,
            |form, environment, _, cx| {
                form.environment = environment;
                form.edited(cx);
                cx.notify();
            },
        );
        let access = AiAccess::default_for(self.environment);
        let environment_note = if access == AiAccess::SuggestOnly {
            "Production connections start with the assistant only suggesting SQL; it runs nothing."
        } else {
            "The assistant may run reads here, in a read-only session. Change it per connection later."
        };

        let left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card(palette)
                    .child(heading("How do you reach it?"))
                    .child(tabs)
                    .child(reach),
            )
            .child(
                card(palette)
                    .child(heading("Name and environment"))
                    .child(labeled(palette, "Name", &self.name))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(muted(palette, "Environment"))
                            .child(environment),
                    )
                    .child(muted(palette, environment_note)),
            );

        let right = div()
            .w(px(360.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.result(palette));

        let mut buttons = div().flex().justify_end().gap_2();
        if self.editing.is_some() {
            buttons = buttons
                .child(button(
                    palette,
                    "forget",
                    "Forget",
                    Kind::Danger,
                    busy,
                    cx,
                    Self::forget,
                ))
                .child(div().flex_1());
        }
        let buttons = buttons
            .child(button(
                palette,
                "cancel",
                "Cancel",
                Kind::Plain,
                false,
                cx,
                |_, cx| {
                    cx.emit(FormEvent::Cancelled);
                },
            ))
            .child(button(
                palette,
                "test",
                "Test",
                Kind::Plain,
                busy,
                cx,
                Self::test,
            ))
            .child(button(
                palette,
                "save",
                "Save",
                Kind::Plain,
                busy,
                cx,
                |f, cx| f.save(false, cx),
            ))
            .child(button(
                palette,
                "connect",
                "Save & connect",
                Kind::Primary,
                busy,
                cx,
                Self::save_and_connect,
            ));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.input))
            .text_color(rgb(palette.work_text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_6()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.title_bar))
                    .child(
                        div()
                            .id("back")
                            .cursor_pointer()
                            .text_color(rgb(palette.muted))
                            .child("← Connections")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                    )
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .child(div().w(px(90.))),
            )
            .child(
                div()
                    .id("form-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_6()
                    .py_5()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(engines)
                    .child(div().flex().gap_4().items_start().child(left).child(right))
                    .child(buttons),
            )
    }
}

impl ConnectionForm {
    fn tls_picker(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(palette, "TLS"))
            .child(segmented(
                palette,
                TlsMode::ALL.map(|mode| {
                    (
                        mode,
                        match mode {
                            TlsMode::Verify => "Verify",
                            TlsMode::Require => "Encrypt only",
                            TlsMode::Off => "Off",
                        },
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
            .child(muted(palette, self.tls.display_name()))
            .into_any_element()
    }

    /// The card on the right: what the last test or connect found.
    fn result(&self, palette: &Palette) -> AnyElement {
        let good = palette.code.string;
        let bad = palette.code.error;
        match &self.state {
            State::Idle => card(palette)
                .child(heading("Test before saving"))
                .child(muted(
                    palette,
                    "Test connects, reads the server’s version, and disconnects. Nothing is stored.",
                ))
                .into_any_element(),
            State::Busy { what, .. } => card(palette).child(heading(what)).into_any_element(),
            State::Tested(tested) => card(palette)
                .border_color(rgb(good))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(good))
                        .child(format!("✓ Connected in {} ms", tested.took.as_millis())),
                )
                .child(muted(
                    palette,
                    format!(
                        "{} {} · TLS {}",
                        self.engine.display_name(),
                        tested.version,
                        self.tls.display_name().to_lowercase()
                    ),
                ))
                .into_any_element(),
            State::Failed { problem, message } => {
                let (headline, advice) = explain(*problem);
                card(palette)
                    .border_color(rgb(bad))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(bad)).child(headline))
                    .child(div().child(advice))
                    .child(
                        div()
                            .p_2()
                            .rounded(px(6.))
                            .bg(rgb(palette.input))
                            .font_family("Menlo")
                            .text_xs()
                            .child(SharedString::from(message.to_string())),
                    )
                    .into_any_element()
            }
            State::Invalid(why) => card(palette)
                .border_color(rgb(bad))
                .child(div().text_color(rgb(bad)).child(SharedString::from(why.to_string())))
                .into_any_element(),
        }
    }
}

fn card(palette: &Palette) -> gpui::Div {
    div()
        .p_4()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .flex()
        .flex_col()
        .gap_3()
}

fn heading(text: &'static str) -> impl IntoElement {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_base()
        .child(text)
}

fn muted(palette: &Palette, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_xs()
        .text_color(rgb(palette.muted))
        .child(text.into())
}

fn labeled(palette: &Palette, label: &'static str, field: &Entity<TextField>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(muted(palette, label))
        // An entity handle is a cheap reference.
        .child(field.clone())
        .into_any_element()
}

/// Side by side, each taking its share of the width.
fn row<const N: usize>(cells: [(f32, AnyElement); N]) -> impl IntoElement {
    div()
        .flex()
        .gap_3()
        .children(cells.into_iter().map(|(share, cell)| {
            div()
                .flex_grow()
                .flex_basis(gpui::relative(share / 4.))
                .min_w_0()
                .child(cell)
        }))
}

/// A row of choices, one picked.
fn segmented<T: Copy + PartialEq + 'static, const N: usize>(
    palette: &Palette,
    choices: [(T, &'static str); N],
    picked: T,
    cx: &Context<ConnectionForm>,
    on_pick: impl Fn(&mut ConnectionForm, T, &mut Window, &mut Context<ConnectionForm>) + Copy + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.input))
        .children(choices.into_iter().map(|(value, label)| {
            let on = value == picked;
            div()
                .id(label)
                .flex_1()
                .px_3()
                .py_1()
                .rounded(px(6.))
                .flex()
                .justify_center()
                .cursor_pointer()
                .text_xs()
                .when(on, |d| {
                    d.bg(rgb(palette.border)).text_color(rgb(palette.work_text))
                })
                .when(!on, |d| d.text_color(rgb(palette.muted)))
                .child(label)
                .on_click(cx.listener(move |form, _, window, cx| on_pick(form, value, window, cx)))
        }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    Primary,
    Danger,
}

fn button(
    palette: &Palette,
    id: &'static str,
    label: &'static str,
    kind: Kind,
    disabled: bool,
    cx: &Context<ConnectionForm>,
    on_click: impl Fn(&mut ConnectionForm, &mut Context<ConnectionForm>) + 'static,
) -> impl IntoElement {
    let (bg, fg, border) = match kind {
        Kind::Primary => (palette.selection, palette.work, palette.selection),
        Kind::Plain => (palette.work, palette.work_text, palette.border),
        Kind::Danger => (palette.work, palette.code.error, palette.border),
    };
    div()
        .id(id)
        .h(px(32.))
        .px_3()
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_xs()
        .when(kind == Kind::Primary, |d| {
            d.font_weight(gpui::FontWeight::MEDIUM)
        })
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, Styled::cursor_pointer)
        .child(label)
        .when(!disabled, |d| {
            d.on_click(cx.listener(move |form, _, _, cx| on_click(form, cx)))
        })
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
