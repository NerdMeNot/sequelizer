//! The connection screen, from the design's `NewConn` board: where the
//! database is (directly, from a URL, or through an SSH bastion), what it
//! is called, what it is for, and Save & connect. Test opens the stepwise
//! test (`checks.rs`). Words fit every engine; the engine's own name and
//! oldest supported version come from `sequelizer-engine`.
//!
//! Passwords go from the field to the IO thread and into the Keychain
//! only after the server accepts them. The store never sees one.

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Stateful, Styled, Subscription, Task, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, ConnectProblem, Engine, Protection, Route, SshKey, TlsMode};
use sequelizer_store::{
    ConnectionSettings, Environment, Group, Joining, PasswordFrom, SavedConnection,
};

use crate::assets::Icon;
use crate::checks::TestRequest;
use crate::db::{self, Connection, Credentials, Password, Target};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{ICON, ICON_SMALL, RADIUS, RADIUS_LARGE, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon, segmented};
use crate::windows;

mod password;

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
    /// Test what is typed, step by step, on the test screen: the request
    /// waits in `take_test` (an event is shared, and a password isn't).
    Test,
    /// The saved connection was forgotten, password and all.
    Forgotten,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    HostAndPort,
    Url,
    Ssh,
}

/// How the bastion is signed in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyFrom {
    Agent,
    File,
}

/// Where the screen is: idle, busy, or showing what the last try found.
enum State {
    Idle,
    Busy {
        what: &'static str,
        _task: Task<()>,
    },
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
    ssh_host: Entity<TextField>,
    ssh_port: Entity<TextField>,
    ssh_user: Entity<TextField>,
    ssh_key: Entity<TextField>,
    /// The key file's passphrase: typed, or left empty to keep the one in
    /// the Keychain.
    ssh_passphrase: Entity<TextField>,
    key_from: KeyFrom,
    /// What the URL was read as, or why it could not be.
    url_note: Option<Result<Box<str>, Box<str>>>,
    tls: TlsMode,
    /// Whether the person (or the URL's `sslmode`) chose the TLS mode, or
    /// it still follows the host: off on this Mac, verified elsewhere.
    tls_chosen: bool,
    /// The person's environments, in pipeline order, and the one picked.
    environments: Box<[Environment]>,
    environment: Environment,
    /// The databases saved so far, by name.
    groups: Box<[Group]>,
    /// The database it is another environment of; `None` makes a new one.
    group: Option<i64>,
    /// A read replica of another connection in that database.
    replica: bool,
    password_source: password::PasswordSource,
    state: State,
    /// What Test asked for, until the window takes it.
    pending_test: Option<TestRequest>,
    /// The fields' events, kept to stay subscribed.
    fields: Vec<Subscription>,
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
    route: Option<Route>,
    group: Option<i64>,
    replica: bool,
    password: PasswordFrom,
}

impl Typed {
    fn settings(&self, engine: Engine) -> ConnectionSettings<'_> {
        ConnectionSettings {
            name: &self.name,
            engine,
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
            tls: self.tls,
            environment: self.environment.id,
            ai_access: self.ai_access,
            route: self.route.as_ref(),
            // A new database is named after the one it connects to.
            joining: match self.group {
                Some(id) => Joining::Group(id),
                None => Joining::New(&self.database),
            },
            replica: self.replica,
            password: &self.password,
        }
    }

    /// Where to connect; the bastion's trusted keys are added just before
    /// connecting (`windows::with_trusted_hosts`).
    fn target(&self) -> Target {
        // The target travels to the IO thread on its own.
        Target {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            tls: self.tls.into(),
            route: self.route.clone(),
            trusted_hosts: Box::default(),
        }
    }
}

impl EventEmitter<FormEvent> for ConnectionForm {}

impl Focusable for ConnectionForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.host.read(cx).focus_handle(cx)
    }
}

/// A field for code: a path or a URL.
fn mono_field(
    text: &str,
    placeholder: &'static str,
    appearance: Appearance,
    cx: &mut Context<ConnectionForm>,
) -> Entity<TextField> {
    cx.new(|cx| {
        let mut field = TextField::new(text, cx)
            .mono()
            .with_placeholder(placeholder);
        field.set_appearance(appearance, cx);
        field
    })
}

/// Where a new connection starts: the first shared environment, else the
/// first that isn't protected, else the first; an empty list (an
/// unreadable store) gives a protected placeholder, the strictest.
fn first_shared(environments: &[Environment]) -> Environment {
    let found = environments
        .iter()
        .find(|e| e.protection == Protection::Shared)
        .or_else(|| environments.iter().find(|e| !e.is_protected()))
        .or_else(|| environments.first());
    // The form keeps its own; the list stays the launcher's.
    found.cloned().unwrap_or_else(|| Environment {
        id: 0,
        name: "production".into(),
        protection: Protection::Protected,
        hue: sequelizer_engine::Hue::Red,
    })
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
        environments: Vec<Environment>,
        groups: Vec<Group>,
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
        let password = secret_field(appearance, saved.is_some(), cx);
        let route = saved.and_then(|s| s.route.as_ref());
        let ssh_host = field(route.map_or("", |r| &r.host), "bastion.example.com", cx);
        let ssh_port = field(&route.map_or(22, |r| r.port).to_string(), "", cx);
        let ssh_user = field(route.map_or("", |r| &r.user), "", cx);
        let (key_from, key_path) = match route.map(|r| &r.key) {
            Some(SshKey::File(path)) => (KeyFrom::File, &**path),
            _ => (KeyFrom::Agent, ""),
        };
        let ssh_key = mono_field(key_path, "~/.ssh/id_ed25519", appearance, cx);
        let ssh_passphrase = secret_field(appearance, saved.is_some(), cx);
        let url = mono_field(
            "",
            "postgres://user@host:5432/database?sslmode=verify-full",
            appearance,
            cx,
        );

        let password_source = password::PasswordSource::new(saved, &password, appearance, cx);
        let mut subscriptions: Vec<Subscription> = [
            &name,
            &host,
            &port,
            &database,
            &user,
            &password,
            &ssh_host,
            &ssh_port,
            &ssh_user,
            &ssh_key,
            &ssh_passphrase,
            &password_source.command,
        ]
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
            tls_chosen: saved.is_some(),
            // A new connection starts in the first shared environment
            // (development, as people start), never a protected one.
            environment: saved
                .map_or_else(|| first_shared(&environments), |s| s.environment.clone()),
            environments: environments.into(),
            group: saved.map(|s| s.group.id),
            replica: saved.is_some_and(|s| s.replica),
            password_source,
            groups: groups.into(),
            reach: if route.is_some() {
                Reach::Ssh
            } else {
                Reach::HostAndPort
            },
            key_from,
            editing,
            name,
            host,
            port,
            database,
            user,
            password,
            url,
            ssh_host,
            ssh_port,
            ssh_user,
            ssh_key,
            ssh_passphrase,
            url_note: None,
            state: State::Idle,
            pending_test: None,
            fields: subscriptions,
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
        // SEQUELIZER_DEV_SSH=user@host:port[:key file]: the SSH tunnel tab
        // filled in, the URL's host then being the database's as the
        // bastion sees it.
        if let Some((user, rest)) = std::env::var("SEQUELIZER_DEV_SSH")
            .ok()
            .as_deref()
            .and_then(|spec| spec.split_once('@'))
        {
            let mut parts = rest.splitn(3, ':');
            let (host, port, key) = (parts.next(), parts.next(), parts.next());
            self.reach = Reach::Ssh;
            self.ssh_user.update(cx, |f, cx| f.set_text(user, cx));
            self.ssh_host
                .update(cx, |f, cx| f.set_text(host.unwrap_or_default(), cx));
            self.ssh_port
                .update(cx, |f, cx| f.set_text(port.unwrap_or("22"), cx));
            if let Some(key) = key {
                self.key_from = KeyFrom::File;
                self.ssh_key.update(cx, |f, cx| f.set_text(key, cx));
            }
            // SEQUELIZER_DEV_SSH_PASSPHRASE: the key file's passphrase.
            if let Ok(passphrase) = std::env::var("SEQUELIZER_DEV_SSH_PASSPHRASE") {
                self.ssh_passphrase
                    .update(cx, |f, cx| f.set_text(&passphrase, cx));
            }
        }
        match press {
            Some("test") => self.test(cx),
            Some("save") => self.save(false, cx),
            Some("connect") => self.save_and_connect(cx),
            _ => {}
        }
    }

    /// Puts the cursor in the first field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let first = match self.reach {
            Reach::HostAndPort => &self.host,
            Reach::Url => &self.url,
            Reach::Ssh => &self.ssh_host,
        };
        first.read(cx).focus_handle(cx).focus(window, cx);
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
            &self.ssh_host,
            &self.ssh_port,
            &self.ssh_user,
            &self.ssh_key,
            &self.ssh_passphrase,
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
        self.follow_defaults(cx);
    }

    /// What follows from the fields until the person decides otherwise:
    /// TLS off for a server on this Mac (a local server rarely has a
    /// certificate, and nothing crosses a network), verified elsewhere;
    /// and the name it will be saved under, shown in the empty Name field.
    fn follow_defaults(&mut self, cx: &mut Context<Self>) {
        let host: Box<str> = self.host.read(cx).text().trim().into();
        if !self.tls_chosen {
            let tls = if on_this_mac(&host) {
                TlsMode::Off
            } else {
                TlsMode::default()
            };
            if tls != self.tls {
                self.tls = tls;
                cx.notify();
            }
        }
        let database = self.database.read(cx).text().trim().to_owned();
        let placeholder = default_name(&database, &host);
        self.name.update(cx, |field, cx| {
            field.set_placeholder(placeholder);
            cx.notify();
        });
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
                    self.tls_chosen = true;
                }
                read.push(format!("TLS {}", self.tls.display_name().to_lowercase()));
                if let Some(password) = &url.password {
                    self.password.update(cx, |f, cx| f.set_text(password, cx));
                    read.push(format!(
                        "a password, which goes to {} and is not saved with the rest",
                        crate::secrets::STORE_NAME
                    ));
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
            default_name(&database, &host).into()
        } else {
            name
        };
        // Moving a connection to an environment of another kind starts its
        // assistant access again from that kind's default.
        let ai_access = self
            .editing
            .as_ref()
            .filter(|saved| saved.environment.protection == self.environment.protection)
            .map_or_else(
                || AiAccess::default_for(self.environment.protection),
                |saved| saved.ai_access,
            );
        Ok(Typed {
            name,
            host,
            port,
            database,
            user,
            tls: self.tls,
            // Typed owns what it saves; the form keeps its pick.
            environment: self.environment.clone(),
            ai_access,
            route: self.route(cx)?,
            group: self.group,
            replica: self.replica && self.group.is_some(),
            password: self.password_source.chosen(cx)?,
        })
    }

    /// The bastion, when the SSH tunnel tab is the way in.
    fn route(&self, cx: &App) -> Result<Option<Route>, Box<str>> {
        if self.reach != Reach::Ssh {
            return Ok(None);
        }
        let text = |field: &Entity<TextField>| -> Box<str> { field.read(cx).text().trim().into() };
        let (host, user) = (text(&self.ssh_host), text(&self.ssh_user));
        if host.is_empty() || user.is_empty() {
            return Err("Fill in the SSH host and user.".into());
        }
        let port_text = text(&self.ssh_port);
        let port = if port_text.is_empty() {
            22
        } else {
            port_text.parse().map_err(|_| {
                format!("The SSH port is a number from 1 to 65535, not {port_text:?}.")
            })?
        };
        let key = match self.key_from {
            KeyFrom::Agent => SshKey::Agent,
            KeyFrom::File => {
                let path = text(&self.ssh_key);
                if path.is_empty() {
                    return Err("Fill in the key file, or sign in with ssh-agent.".into());
                }
                SshKey::File(path)
            }
        };
        Ok(Some(Route::new(&host, &user).with_port(port).with_key(key)))
    }

    /// The title the window shows over the form.
    pub const fn title(&self) -> &'static str {
        if self.editing.is_some() {
            "Edit connection"
        } else {
            "New connection"
        }
    }

    /// The secrets to try, for the test: what was typed, else the stored
    /// ones when editing, else none. Nothing typed is stored.
    fn credentials(&self, cx: &App) -> Credentials {
        let editing = self.editing.as_ref().map(|saved| saved.id);
        let text = |field: &Entity<TextField>| -> Box<str> { field.read(cx).text().trim().into() };
        let typed = self.password.read(cx).text();
        let wanted = db::LibpqFor {
            host: text(&self.host),
            port: text(&self.port)
                .parse()
                .unwrap_or_else(|_| self.engine.default_port()),
            database: text(&self.database),
            user: text(&self.user),
        };
        Credentials {
            password: if typed.is_empty() {
                self.password_source
                    .untyped(editing.map(db::account_for), wanted, cx)
            } else {
                Password::Given(typed.into())
            },
            passphrase: secret(
                &self.ssh_passphrase,
                editing.map(db::passphrase_account_for),
                cx,
            ),
        }
    }

    /// Asks for the test screen with what is typed. Nothing is saved.
    pub fn test(&mut self, cx: &mut Context<Self>) {
        let typed = match self.typed(cx) {
            Ok(typed) => typed,
            Err(why) => return self.invalid(why, cx),
        };
        let request = TestRequest {
            target: typed.target(),
            credentials: self.credentials(cx),
            engine: self.engine,
            protection: self.environment.protection,
            editing: self.editing.is_some(),
        };
        self.state = State::Idle;
        self.pending_test = Some(request);
        cx.emit(FormEvent::Test);
        cx.notify();
    }

    /// The test Test asked for, once.
    pub const fn take_test(&mut self, _: &mut Context<Self>) -> Option<TestRequest> {
        self.pending_test.take()
    }

    /// Turns an edit into a new connection with the same settings: Duplicate.
    /// The password stays with the original; a copy asks for it.
    pub fn make_copy(&mut self, cx: &mut Context<Self>) {
        let Some(original) = self.editing.take() else {
            return;
        };
        self.name.update(cx, |f, cx| {
            f.set_text(&format!("{} copy", original.name), cx);
        });
        let appearance = self.appearance;
        self.password = secret_field(appearance, false, cx);
        self.ssh_passphrase = secret_field(appearance, false, cx);
        for field in [&self.password, &self.ssh_passphrase] {
            self.fields.push(
                cx.subscribe(field, |form, _, event: &FieldEvent, cx| match event {
                    FieldEvent::Changed => form.edited(cx),
                    FieldEvent::Submit => form.save_and_connect(cx),
                }),
            );
        }
        cx.notify();
    }

    /// Saves, then connects with what was typed. The password is stored
    /// only once the server accepts it. If connecting fails the settings
    /// stay saved, and the form stays open to fix them.
    pub fn save_and_connect(&mut self, cx: &mut Context<Self>) {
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
        // Copied once to reach the IO thread; dropped after connecting.
        let typed_in = |field: &Entity<TextField>| -> Option<Box<str>> {
            let text = field.read(cx).text();
            (!text.is_empty()).then(|| text.into())
        };
        let (typed_password, typed_passphrase) =
            (typed_in(&self.password), typed_in(&self.ssh_passphrase));
        let task = cx.spawn(async move |form, cx| {
            let saving = cx.update(|cx| {
                // The settings are owned by the job on the store's thread.
                let local = cx.global::<Local>();
                local.ask(move |store| {
                    let id = store.save_connection(id, &typed.settings(engine))?;
                    // Read back: the store decides its database's id.
                    store
                        .connections()?
                        .into_iter()
                        .find(|saved| saved.id == id)
                        .ok_or_else(|| {
                            sequelizer_store::Error::Unreadable("the connection just saved".into())
                        })
                })
            });
            let saved = match saving.await {
                Some(Ok(saved)) => saved,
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
            // Typed ones are stored once accepted (asked ones never are);
            // otherwise from where the connection says.
            let stored = Credentials::of(&saved);
            let password = match (&saved.password, typed_password) {
                (PasswordFrom::System, Some(password)) => Password::Remember {
                    account: db::account_for(saved.id),
                    password,
                },
                // Typed for another source: used now, never kept.
                (_, Some(password)) => Password::Given(password),
                (_, _) => stored.password,
            };
            let credentials = Credentials {
                password,
                passphrase: match typed_passphrase {
                    Some(password) => Password::Remember {
                        account: db::passphrase_account_for(saved.id),
                        password,
                    },
                    None => stored.passphrase,
                },
            };
            let ready = cx.update(|cx| windows::with_trusted_hosts(windows::target_of(&saved), cx));
            let target = ready.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let opened = opening.await;
            form.update(cx, |form, cx| match opened {
                Ok(connection) => {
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
        let forgetting = db::forget_password(cx.global::<Io>(), id);
        let removing = cx
            .global::<Local>()
            .ask(move |store| store.forget_connection(id));
        let task = cx.spawn(async move |form, cx| {
            let (password, removed) = (forgetting.await, removing.await);
            form.update(cx, |form, cx| match (password, removed) {
                (Ok(()), Some(Ok(_))) => cx.emit(FormEvent::Forgotten),
                (Err(error), _) => {
                    form.invalid(format!("The saved password stays: {error}").into(), cx);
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

/// A secret typed in `field`: tried, and stored under `account` once it
/// is accepted when the connection is saved; empty means the one stored
/// under `account`, if any.
fn secret(field: &Entity<TextField>, stored: Option<Box<str>>, cx: &App) -> Password {
    let typed = field.read(cx).text();
    match (typed.is_empty(), stored) {
        (false, _) => Password::Given(typed.into()),
        (true, Some(account)) => Password::Keychain(account),
        (true, None) => Password::None,
    }
}

/// A field for a secret: dots, and a hint saying where it is kept.
fn secret_field(appearance: Appearance, editing: bool, cx: &mut App) -> Entity<TextField> {
    let hint = password::kept_hint(editing);
    cx.new(|cx| {
        let mut field = TextField::new("", cx).secret().with_placeholder(hint);
        field.set_appearance(appearance, cx);
        field
    })
}

/// What to say about a failed connect: a headline and what to try. The
/// words hold for every engine.
pub fn explain(problem: ConnectProblem) -> (String, &'static str) {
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
            "Type it in the Password field, or choose under Password from where Sequelizer finds it. It is never kept in Sequelizer’s own files.",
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
        ConnectProblem::SshHostUnknown => (
            "This bastion’s key isn’t known yet".into(),
            "Sequelizer hasn’t met this SSH server before, and it isn’t in ~/.ssh/known_hosts. Check the fingerprint with whoever runs the bastion, then trust it.",
        ),
        ConnectProblem::SshHostChanged => (
            "The bastion’s key has changed".into(),
            "It doesn’t match the key known for this host. The server may have been rebuilt, or something may be in the middle. Sequelizer won’t connect until the old key is removed from ~/.ssh/known_hosts.",
        ),
        ConnectProblem::SshRefused => (
            "The bastion refused the key".into(),
            "No key offered was accepted for this SSH user. Check the user, and that the key is in ssh-agent (ssh-add -l) or that the key file is the right one.",
        ),
        ConnectProblem::SshNoKeys => (
            "No key to sign in to the bastion with".into(),
            "ssh-agent has no keys, or the key file couldn’t be read. Check the key file’s path, or add a key to ssh-agent with ssh-add.",
        ),
        ConnectProblem::SshPassphraseNeeded => (
            "The key file needs its passphrase".into(),
            "It is locked with one. Type it in the Passphrase field: it is kept in the system’s password store, never in Sequelizer’s own files.",
        ),
        ConnectProblem::SshPassphraseRefused => (
            "The passphrase doesn’t unlock the key file".into(),
            "Check it and type it again. The key file itself was read.",
        ),
        ConnectProblem::SshTunnel => (
            "The bastion couldn’t reach the database".into(),
            "SSH signed in, but the bastion couldn’t open a connection to the database’s host and port. Check the host as the bastion sees it, and that the bastion allows forwarding.",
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
            "form-tabs",
            [
                (Reach::HostAndPort, "Host & port", None),
                (Reach::Url, "URL", None),
                (Reach::Ssh, "SSH tunnel", None),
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
                .min_w_0()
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
            Reach::Ssh => self.ssh_fields(palette, cx),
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
                        format!("A password inside the URL goes to {} and is left out of what is saved.", crate::secrets::STORE_NAME),
                    ))
                    .into_any_element()
            }
        };
        card(palette)
            .child(div().title().child("How do you reach it?"))
            .child(div().flex().child(tabs))
            .child(reach)
            .child(self.password_picker(palette, cx))
    }

    /// The SSH tunnel tab: the bastion, how to sign in to it, and the
    /// database as the bastion sees it.
    fn ssh_fields(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let key_picker = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label(palette, "Sign in with"))
            .child(div().flex().child(segmented(
                palette,
                "form-route",
                [
                    (KeyFrom::Agent, "ssh-agent", None),
                    (KeyFrom::File, "Key file", None),
                ],
                self.key_from,
                cx,
                |form, key_from, _, cx| {
                    form.key_from = key_from;
                    form.edited(cx);
                    cx.notify();
                },
            )))
            .into_any_element();
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(row([
                (3., labeled(palette, "SSH host", &self.ssh_host)),
                (1., labeled(palette, "SSH port", &self.ssh_port)),
            ]))
            .child(row([
                (2., labeled(palette, "SSH user", &self.ssh_user)),
                (2., key_picker),
            ]))
            .when(self.key_from == KeyFrom::File, |d| {
                d.child(row([
                    (3., labeled(palette, "Key file", &self.ssh_key)),
                    (2., labeled(palette, "Passphrase, if it has one", &self.ssh_passphrase)),
                ]))
            })
            .child(row([
                (
                    3.,
                    labeled(palette, "Database host, as the bastion sees it", &self.host),
                ),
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
            // In a row of one, whose cell's width is set rather than
            // stretched: straight in this column, the note was measured
            // wider than the column and ran past the card.
            .child(row([(
                1.,
                note_text(
                    palette,
                    format!("The bastion’s key is checked against ~/.ssh/known_hosts and the keys you trusted here. A key file is read only while signing in, and its passphrase is kept in {}.", crate::secrets::STORE_NAME),
                )
                .into_any_element(),
            )]))
            .into_any_element()
    }

    /// The name people will know it by, and what it is for.
    fn name_card(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let environment = segmented(
            palette,
            "form-environment",
            self.environments
                .iter()
                .map(|e| (e.id, e.name.to_string(), Some(palette.hue(e.hue)))),
            self.environment.id,
            cx,
            |form, id, _, cx| {
                if let Some(picked) = form.environments.iter().find(|e| e.id == id) {
                    // The form's pick, kept apart from the list it came from.
                    form.environment = picked.clone();
                }
                form.edited(cx);
                cx.notify();
            },
        );
        let note = if self.environment.is_protected() {
            "Protected: marked in red everywhere, and the assistant starts out only suggesting SQL; it runs nothing."
        } else {
            "The assistant may run reads here, in a read-only session. You can change that for this connection later."
        };
        card(palette)
            .child(div().title().child("What is this connection?"))
            // With no database saved yet there is nothing to join.
            .when(!self.groups.is_empty(), |card| {
                card.child(self.database_picker(palette, cx))
            })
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

    /// A new database, or another environment (or a replica) of one
    /// saved: what it will share and what stays its own.
    fn database_picker(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let joining = self.group.is_some();
        let which = segmented(
            palette,
            "form-joining",
            [
                (false, "A new database", None),
                (true, "Another environment of one you have", None),
            ]
            .into_iter()
            .filter(|(joins, ..)| !joins || !self.groups.is_empty()),
            joining,
            cx,
            |form, joins, _, cx| {
                form.group = joins.then(|| form.groups.first().map(|g| g.id)).flatten();
                form.edited(cx);
                cx.notify();
            },
        );
        let group = self
            .group
            .and_then(|id| self.groups.iter().find(|g| g.id == id));
        let summary = match group {
            Some(group) if self.replica => format!(
                "A read replica in {}: it shares {}'s knowledge, saved SQL and history, and is read like the connection it copies. Its login and settings stay its own.",
                group.name, group.name
            ),
            Some(group) => format!(
                "Joins {} as {}: it shares {}'s knowledge, saved SQL and history. Its login, safety and AI settings stay its own.",
                group.name, self.environment.name, group.name
            ),
            None => "A database of its own, named after the database below. Add its other environments to it later, and they share what is learned about it.".to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().flex().child(which))
            .when(joining, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(label(palette, "Database"))
                        .child(div().flex().child(segmented(
                            palette,
                            "form-group",
                            self.groups.iter().map(|g| (g.id, g.name.to_string(), None)),
                            self.group.unwrap_or_default(),
                            cx,
                            |form, id, _, cx| {
                                form.group = Some(id);
                                form.edited(cx);
                                cx.notify();
                            },
                        ))),
                )
                .child(div().flex().child(segmented(
                    palette,
                    "form-replica",
                    [
                        (false, "An environment", None),
                        (true, "A read replica", None),
                    ],
                    self.replica,
                    cx,
                    |form, replica, _, cx| {
                        form.replica = replica;
                        form.edited(cx);
                        cx.notify();
                    },
                )))
            })
            .child(note_text(palette, summary))
    }

    fn tls_picker(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label(palette, "TLS"))
            .child(segmented(
                palette,
                "form-tls",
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
                    form.tls_chosen = true;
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
                    "Test takes each step of connecting and shows what it found and how long it took. Nothing is stored, the password included.",
                ))
                .into_any_element(),
            State::Busy { what, .. } => card(palette)
                .child(headline(Icon::Play, palette.accent, (*what).to_owned()))
                .child(note_text(palette, "The window stays usable meanwhile."))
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
pub fn card(palette: &Palette) -> Div {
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
pub fn note_text(palette: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        // A flex column, so the text is stretched to the note's width. In a
        // plain block box taffy gave the text the width of a measure made
        // against too wide a space, and the SSH tunnel's note ran past its
        // card (see `ssh_fields`).
        .flex()
        .flex_col()
        .small()
        .text_color(rgb(palette.muted))
        .child(text.into())
}

fn labeled(palette: &Palette, text: &'static str, field: &Entity<TextField>) -> AnyElement {
    div()
        .min_w_0()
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

/// Whether `host` is this Mac: loopback, or a socket's directory.
fn on_this_mac(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.starts_with('/')
}

/// The name a connection is saved under when none is typed: its
/// database, and the host when that isn't this Mac.
fn default_name(database: &str, host: &str) -> String {
    if database.is_empty() || host.is_empty() || on_this_mac(host) {
        database.to_owned()
    } else {
        format!("{database} on {host}")
    }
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

    #[test]
    fn a_server_on_this_mac_starts_without_tls_and_is_named_after_its_database() {
        for host in ["localhost", "127.0.0.1", "::1", "/tmp"] {
            assert!(super::on_this_mac(host), "{host}");
            assert_eq!(super::default_name("sqz_demo", host), "sqz_demo");
        }
        assert!(!super::on_this_mac("db.example.internal"));
        assert!(!super::on_this_mac("127.0.0.2.example.com"));
        assert_eq!(
            super::default_name("orders", "db.example.internal"),
            "orders on db.example.internal"
        );
        assert_eq!(super::default_name("", "db.example.internal"), "");
    }
}
