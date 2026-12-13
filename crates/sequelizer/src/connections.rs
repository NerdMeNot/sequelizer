//! The More options sheet (the Arriving boards' R3), over Home: General
//! (where the database is, the login and its password), TLS (the mode, and
//! the server's CA certificate and a client certificate chosen as files and
//! copied in), an SSH tunnel (a bastion, and a key copied in or pasted), and
//! what it is saved as. Connect connects first and saves only once the
//! server accepts it; if it fails, the connection is checked step by step
//! in place, and nothing is saved. Edit and Duplicate use the same sheet.
//! Words fit every engine; the engine's own name comes from
//! `sequelizer-engine`.
//!
//! Passwords, passphrases and keys go from the sheet to the IO thread and
//! into the secrets only after the server accepts them. The store never
//! sees one; it keeps the certificates.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, AsyncApp, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, WeakEntity,
    Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, ConnectProblem, Engine, Protection, Route, SshKey, TlsMode};
use sequelizer_store::{
    ConnectionSettings, Environment, Group, Joining, KeptFile, PasswordFrom, SavedConnection,
    TlsFiles,
};

use crate::assets::Icon;
use crate::checks::{TestEvent, TestRequest, TestScreen};
use crate::db::{self, Connection, Credentials, Password, Target, TlsCopies};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{ICON_SMALL, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon, popover_shadow, segmented};
use crate::windows;

mod files;
mod password;

actions!(connections, [CloseSheet]);

/// The sheet's own context, for esc.
const CONTEXT: &str = "Sheet";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("escape", CloseSheet, Some(CONTEXT)),
        gpui::KeyBinding::new("escape", CloseSheet, Some("Sheet > TextField")),
    ]);
}

/// What the sheet tells Home.
pub enum FormEvent {
    /// Closed without saving.
    Cancelled,
    /// Connected, then saved: the connection is open. `new` unless an
    /// edit was saved.
    Opened {
        saved: Box<SavedConnection>,
        connection: Box<Connection>,
        new: bool,
    },
    /// The saved connection was forgotten, password and all.
    Forgotten,
}

/// How the bastion is signed in to.
enum Key {
    /// ssh-agent, when no key was chosen.
    Agent,
    /// A key file read from where it is, as saved before keys were copied
    /// in.
    File(Box<str>),
    /// A key copied into Sequelizer: its name, and its text when chosen
    /// now (`None`: the one already kept).
    Kept {
        name: Box<str>,
        text: Option<Box<str>>,
    },
}

/// A client certificate, kept, and its key when chosen now (`None`: the
/// one already kept).
struct Client {
    cert: KeptFile,
    key: Option<Box<str>>,
}

/// What the person chose, rather than what follows from the names typed.
#[derive(Debug, Clone, Copy, Default)]
struct Chosen {
    /// The TLS mode (or a pasted URL's `sslmode` did); else it follows the
    /// host: off on this Mac, verified elsewhere.
    tls: bool,
    /// The environment; else it follows the host's and database's names.
    environment: bool,
}

/// Files being read, off the UI thread.
#[derive(Debug, Clone, Copy, Default)]
struct Reading {
    files: usize,
    /// Connect once they are in (`SEQUELIZER_DEV_PRESS`).
    then_connect: bool,
}

/// The rows a file is chosen on, for what went wrong choosing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Ca,
    Client,
    Key,
}

/// Where the sheet is.
enum State {
    Idle,
    Connecting {
        _task: Task<()>,
    },
    /// It didn't connect: checked step by step, in place.
    Failed {
        check: Entity<TestScreen>,
        _events: Subscription,
        /// Follows the check as its steps come in, so its end (and Trust)
        /// is in view.
        _follow: Subscription,
    },
    /// Connected, but it couldn't be saved.
    NotSaved(Box<str>),
    /// The sheet cannot be used as it is, and this says why.
    Invalid(Box<str>),
}

pub struct ConnectionForm {
    appearance: Appearance,
    engine: Engine,
    /// The saved connection being edited, if any.
    editing: Option<SavedConnection>,
    name: Entity<TextField>,
    host: Entity<TextField>,
    port: Entity<TextField>,
    database: Entity<TextField>,
    user: Entity<TextField>,
    password: Entity<TextField>,
    tls: TlsMode,
    /// What the person chose, rather than what follows from the names.
    chosen: Chosen,
    ca: Option<KeptFile>,
    client: Option<Client>,
    tunnel: bool,
    /// The bastion, `host[:port]`.
    bastion: Entity<TextField>,
    ssh_user: Entity<TextField>,
    key: Key,
    /// The key's passphrase: typed, or empty for the one kept.
    ssh_passphrase: Entity<TextField>,
    /// What went wrong choosing a file, and on which row.
    file_problem: Option<(Row, Box<str>)>,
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
    /// Files being read, off the UI thread.
    reading: Reading,
    /// The body's scroll, brought to the check when a try fails.
    scroll: gpui::ScrollHandle,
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
    files: TlsFiles,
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

    /// Where to connect, with the files as chosen now; the bastion's
    /// trusted keys are added just before connecting
    /// (`windows::prepared`).
    fn target(&self) -> Target {
        // The target travels to the IO thread on its own.
        let bytes = |file: &KeptFile| std::sync::Arc::from(&*file.pem);
        Target {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            tls: self.tls.into(),
            route: self.route.clone(),
            trusted_hosts: Box::default(),
            tls_files: TlsCopies {
                saved: None,
                ca: self.files.ca.as_ref().map(bytes),
                client_cert: self.files.client_cert.as_ref().map(bytes),
            },
        }
    }
}

impl EventEmitter<FormEvent> for ConnectionForm {}

impl Focusable for ConnectionForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.host.read(cx).focus_handle(cx)
    }
}

/// Where a new connection starts before anything is typed: the first
/// shared environment, else the first that isn't protected, else the
/// first; an empty list (an unreadable store) gives a protected
/// placeholder, the strictest.
fn first_shared(environments: &[Environment]) -> Environment {
    let found = environments
        .iter()
        .find(|e| e.protection == Protection::Shared)
        .or_else(|| environments.iter().find(|e| !e.is_protected()))
        .or_else(|| environments.first());
    // The sheet keeps its own; the list stays Home's.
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

/// `host[:port]`, `[::1]:port`, or why it isn't one.
fn host_and_port(text: &str, default: u16) -> Result<(Box<str>, u16), String> {
    let text = text.trim();
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest
                .split_once(']')
                .ok_or_else(|| format!("{text:?} opens a [ it doesn't close."))?;
            (host, after.strip_prefix(':'))
        }
        None => match text.rsplit_once(':') {
            // Two colons or more without brackets: an IPv6 address alone.
            Some((host, _)) if host.contains(':') => (text, None),
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
    };
    let port = match port {
        None | Some("") => default,
        Some(port) => port
            .parse()
            .map_err(|_| format!("The port is a number from 1 to 65535, not {port:?}."))?,
    };
    if host.is_empty() {
        return Err("Fill in the bastion's host.".into());
    }
    Ok((host.into(), port))
}

/// Whether what was typed in Host is a whole address to read into the
/// fields (a URL, key=value, `user@host`) rather than a host name.
fn is_address(text: &str) -> bool {
    text.contains("://") || text.contains('=') || text.contains('@')
}

impl ConnectionForm {
    /// A sheet for a new connection, or for editing `editing`.
    pub fn new(
        editing: Option<SavedConnection>,
        environments: Vec<Environment>,
        groups: Vec<Group>,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let engine = editing.as_ref().map_or(Engine::Postgres, |s| s.engine);
        let saved = editing.as_ref();
        let port = saved
            .map_or_else(|| engine.default_port(), |s| s.port)
            .to_string();
        let name = plain_field(saved.map_or("", |s| &s.name), "", appearance, cx);
        let host = plain_field(
            saved.map_or("", |s| &s.host),
            "db.example.internal",
            appearance,
            cx,
        );
        let port = plain_field(&port, "", appearance, cx);
        let database = plain_field(saved.map_or("", |s| &s.database), "", appearance, cx);
        let user = plain_field(saved.map_or("", |s| &s.user), "", appearance, cx);
        let password = secret_field(appearance, saved.is_some(), cx);
        let route = saved.and_then(|s| s.route.as_ref());
        let bastion_text = route.map_or_else(String::new, |r| match r.port {
            22 => r.host.to_string(),
            port => format!("{}:{port}", r.host),
        });
        let bastion = plain_field(&bastion_text, "bastion.example.com:22", appearance, cx);
        let ssh_user = plain_field(route.map_or("", |r| &r.user), "", appearance, cx);
        let key = match route.map(|r| &r.key) {
            Some(SshKey::File(path)) => Key::File(path.clone()),
            Some(SshKey::Kept(name)) => Key::Kept {
                name: name.clone(),
                text: None,
            },
            Some(SshKey::Agent) | None => Key::Agent,
        };
        let ssh_passphrase = secret_field(appearance, saved.is_some(), cx);

        let password_source = password::PasswordSource::new(saved, &password, cx);
        let mut subscriptions: Vec<Subscription> = [
            &name,
            &port,
            &database,
            &user,
            &password,
            &bastion,
            &ssh_user,
            &ssh_passphrase,
        ]
        .into_iter()
        .map(|field| {
            cx.subscribe(field, |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => form.edited(cx),
                FieldEvent::Submit => form.connect(cx),
            })
        })
        .collect();
        subscriptions.push(
            cx.subscribe(&host, |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => form.host_typed(cx),
                FieldEvent::Submit => form.connect(cx),
            }),
        );
        if let Some(saved) = saved {
            // Detached: it only fills the sheet, and does nothing once the
            // sheet is gone.
            Self::load_files(saved.id, cx).detach();
        }
        let reading = usize::from(saved.is_some());

        Self {
            appearance,
            engine,
            tls: saved.map_or_else(TlsMode::default, |s| s.tls),
            chosen: Chosen {
                tls: saved.is_some(),
                environment: saved.is_some(),
            },
            ca: None,
            client: None,
            tunnel: route.is_some(),
            // A new connection starts in the first shared environment
            // until its names say otherwise.
            environment: saved
                .map_or_else(|| first_shared(&environments), |s| s.environment.clone()),
            environments: environments.into(),
            group: saved.map(|s| s.group.id),
            replica: saved.is_some_and(|s| s.replica),
            password_source,
            groups: groups.into(),
            key,
            editing,
            name,
            host,
            port,
            database,
            user,
            password,
            bastion,
            ssh_user,
            ssh_passphrase,
            file_problem: None,
            state: State::Idle,
            reading: Reading {
                files: reading,
                then_connect: false,
            },
            scroll: gpui::ScrollHandle::new(),
            fields: subscriptions,
        }
    }

    /// The files kept for saved connection `id`, read for the sheet.
    fn load_files(id: i64, cx: &Context<Self>) -> Task<()> {
        let reading = cx.global::<Local>().ask(move |store| store.tls_files(id));
        cx.spawn(async move |form, cx| {
            let Some(Ok(files)) = reading.await else {
                form.update(cx, ConnectionForm::read_one).ok();
                return;
            };
            form.update(cx, |form, cx| {
                // Unless the person chose others meanwhile.
                if form.ca.is_none() {
                    form.ca = files.ca;
                }
                if form.client.is_none() {
                    form.client = files.client_cert.map(|cert| Client { cert, key: None });
                }
                form.read_one(cx);
            })
            .ok();
        })
    }

    /// `SEQUELIZER_DEV_OPEN` and `SEQUELIZER_DEV_PRESS=connect`: types
    /// `url` into Host (read into the fields as a pasted URL is) and
    /// presses Connect once any files are read; `SEQUELIZER_DEV_SSH` and
    /// `SEQUELIZER_DEV_TLS_CA` fill the tunnel and the CA file. For
    /// development, never in normal use.
    pub fn drive(&mut self, url: &str, press: Option<&str>, cx: &mut Context<Self>) {
        self.host.update(cx, |field, cx| field.set_text(url, cx));
        // The field's change event arrives after this update; read now so
        // Connect below sees the filled fields.
        self.host_typed(cx);
        // SEQUELIZER_DEV_SSH=user@host:port[:key file]: the tunnel, the
        // URL's host being the database's as the bastion sees it.
        if let Some((user, rest)) = std::env::var("SEQUELIZER_DEV_SSH")
            .ok()
            .as_deref()
            .and_then(|spec| spec.split_once('@'))
        {
            let mut parts = rest.splitn(3, ':');
            let (host, port, key) = (parts.next(), parts.next(), parts.next());
            self.tunnel = true;
            self.ssh_user.update(cx, |f, cx| f.set_text(user, cx));
            let bastion = format!("{}:{}", host.unwrap_or_default(), port.unwrap_or("22"));
            self.bastion.update(cx, |f, cx| f.set_text(&bastion, cx));
            if let Some(key) = key {
                self.take_files(Row::Key, vec![PathBuf::from(key)], cx);
            }
            if let Ok(passphrase) = std::env::var("SEQUELIZER_DEV_SSH_PASSPHRASE") {
                self.ssh_passphrase
                    .update(cx, |f, cx| f.set_text(&passphrase, cx));
            }
        }
        if let Ok(ca) = std::env::var("SEQUELIZER_DEV_TLS_CA") {
            self.take_files(Row::Ca, vec![PathBuf::from(ca)], cx);
        }
        if press == Some("connect") {
            if self.reading.files == 0 {
                self.connect(cx);
            } else {
                self.reading.then_connect = true;
            }
        }
    }

    /// Puts the cursor in the first field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.host.read(cx).focus_handle(cx).focus(window, cx);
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
            &self.bastion,
            &self.ssh_user,
            &self.ssh_passphrase,
        ] {
            field.update(cx, |f, cx| f.set_appearance(appearance, cx));
        }
        if let State::Failed { check, .. } = &self.state {
            check.update(cx, |check, cx| check.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// Anything typed makes the last result stale.
    fn edited(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Idle | State::Connecting { .. }) {
            self.state = State::Idle;
            cx.notify();
        }
        self.follow_defaults(cx);
    }

    /// What follows from the fields until the person decides otherwise:
    /// TLS off for a server on this Mac, verified elsewhere; the
    /// environment its names suggest; and the name it will be saved under,
    /// shown in the empty Name field.
    fn follow_defaults(&mut self, cx: &mut Context<Self>) {
        let host: Box<str> = self.host.read(cx).text().trim().into();
        let database: Box<str> = self.database.read(cx).text().trim().into();
        if !self.chosen.tls {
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
        if !self.chosen.environment
            && let Some(guess) =
                crate::arrive::guess_environment(&self.environments, &host, &database, false)
            && guess.id != self.environment.id
        {
            // The sheet's pick, kept apart from the list it came from.
            self.environment = guess.clone();
            cx.notify();
        }
        let placeholder = default_name(&database, &host);
        self.name.update(cx, |field, cx| {
            field.set_placeholder(placeholder);
            cx.notify();
        });
    }

    /// Host was typed: a whole address pasted there (a URL, key=value,
    /// `user@host`) is read into the fields; a host name is just that.
    fn host_typed(&mut self, cx: &mut Context<Self>) {
        // Copied: the fields below are updated while it is read.
        let text: Box<str> = self.host.read(cx).text().trim().into();
        if !is_address(&text) {
            return self.edited(cx);
        }
        let read = match db::read_address(self.engine, &text) {
            Ok(read) => read,
            Err(error) => {
                return self.invalid(format!("Can't read this address: {error}").into(), cx);
            }
        };
        let fill = |field: &Entity<TextField>, value: &str, cx: &mut Context<Self>| {
            field.update(cx, |f, cx| f.set_text(value, cx));
        };
        fill(&self.host, read.host.as_deref().unwrap_or_default(), cx);
        if let Some(port) = read.port {
            fill(&self.port, &port.to_string(), cx);
        }
        if let Some(database) = &read.database {
            fill(&self.database, database, cx);
        }
        if let Some(user) = &read.user {
            fill(&self.user, user, cx);
        }
        if let Some(password) = &read.password {
            fill(&self.password, password, cx);
        }
        if let Some(tls) = read.tls {
            self.tls = tls;
            self.chosen.tls = true;
        }
        self.edited(cx);
        cx.notify();
    }

    /// The sheet as settings, or why it cannot be used yet.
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
        if self.tls == TlsMode::Off && (self.ca.is_some() || self.client.is_some()) {
            return Err(
                "TLS is off, so the certificates chosen would go unused: pick Require or Verify full, or remove them."
                    .into(),
            );
        }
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
            // Typed owns what it saves; the sheet keeps its pick.
            environment: self.environment.clone(),
            ai_access,
            route: self.route(cx)?,
            group: self.group,
            replica: self.replica && self.group.is_some(),
            password: self.password_source.chosen(),
            files: TlsFiles {
                // Typed owns what it saves; the sheet keeps showing them.
                ca: self.ca.clone(),
                client_cert: self.client.as_ref().map(|c| c.cert.clone()),
            },
        })
    }

    /// The bastion, when the tunnel is on.
    fn route(&self, cx: &App) -> Result<Option<Route>, Box<str>> {
        if !self.tunnel {
            return Ok(None);
        }
        let (host, port) = host_and_port(self.bastion.read(cx).text(), 22)?;
        let user = self.ssh_user.read(cx).text().trim();
        if user.is_empty() {
            return Err("Fill in the bastion's user.".into());
        }
        let key = match &self.key {
            Key::Agent => SshKey::Agent,
            Key::File(path) => SshKey::File(path.clone()),
            Key::Kept { name, .. } => SshKey::Kept(name.clone()),
        };
        Ok(Some(Route::new(&host, user).with_port(port).with_key(key)))
    }

    /// The title over the sheet.
    pub const fn title(&self) -> &'static str {
        if self.editing.is_some() {
            "Edit connection"
        } else {
            "New connection"
        }
    }

    /// Add an environment: the new connection joins database `group`.
    pub fn join(&mut self, group: i64, cx: &mut Context<Self>) {
        if self.groups.iter().any(|g| g.id == group) {
            self.group = Some(group);
            self.replica = false;
            cx.notify();
        }
    }

    /// Turns an edit into a new connection with the same settings: Duplicate.
    /// The password and keys stay with the original; a copy asks for them.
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
        if let Key::Kept { .. } = self.key {
            self.key = Key::Agent;
        }
        // The client key stays with the original; the certificates are
        // copied with the rest once they are read.
        self.client = None;
        for field in [&self.password, &self.ssh_passphrase] {
            self.fields.push(
                cx.subscribe(field, |form, _, event: &FieldEvent, cx| match event {
                    FieldEvent::Changed => form.edited(cx),
                    FieldEvent::Submit => form.connect(cx),
                }),
            );
        }
        cx.notify();
    }

    /// Opens the system's panel to choose the file (or files) for `row`.
    fn choose(row: Row, cx: &Context<Self>) {
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            // A client certificate and its key may be two files.
            multiple: row == Row::Client,
            prompt: Some("Copy in".into()),
        });
        cx.spawn(async move |form, cx| {
            if let Ok(Ok(Some(paths))) = asked.await {
                form.update(cx, |form, cx| form.take_files(row, paths, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Reads the files chosen for `row` off the UI thread, checks them and
    /// copies them in; what is wrong with them is said on the row.
    fn take_files(&mut self, row: Row, paths: Vec<PathBuf>, cx: &Context<Self>) {
        let reading = cx.background_spawn(async move {
            paths
                .iter()
                .map(|path| files::read(path))
                .collect::<Result<Vec<_>, String>>()
        });
        let task = cx.spawn(async move |form, cx| {
            let read = reading.await;
            form.update(cx, |form, cx| {
                form.file_problem = None;
                let taken = read.and_then(|files| form.take(row, files));
                if let Err(why) = taken {
                    form.file_problem = Some((row, why.into()));
                }
                form.edited(cx);
                form.read_one(cx);
            })
            .ok();
        });
        // Detached: it only fills the sheet, and does nothing once the
        // sheet is gone.
        task.detach();
        self.reading.files += 1;
    }

    /// A file has been read: Connect, if it waited for the files.
    fn read_one(&mut self, cx: &mut Context<Self>) {
        self.reading.files = self.reading.files.saturating_sub(1);
        if self.reading.then_connect && self.reading.files == 0 {
            self.reading.then_connect = false;
            self.connect(cx);
        }
        cx.notify();
    }

    /// The files read for `row`, checked, in their place.
    fn take(&mut self, row: Row, files: Vec<KeptFile>) -> Result<(), String> {
        match row {
            Row::Ca => {
                let file = files.into_iter().next().ok_or("No file was chosen.")?;
                self.ca = Some(files::ca(file)?);
                // A CA file is for checking the server: Verify full.
                self.tls = TlsMode::Verify;
                self.chosen.tls = true;
            }
            Row::Client => {
                let (cert, key) = files::client(&files)?;
                self.client = Some(Client {
                    cert,
                    key: Some(key),
                });
                if self.tls == TlsMode::Off {
                    self.tls = TlsMode::Require;
                    self.chosen.tls = true;
                }
            }
            Row::Key => {
                let file = files.into_iter().next().ok_or("No file was chosen.")?;
                let text = std::str::from_utf8(&file.pem)
                    .map_err(|_| format!("{} isn't a key file (text).", file.name))?;
                let text = files::ssh_key(&file.name, text)?;
                self.key = Key::Kept {
                    name: file.name,
                    text: Some(text),
                };
            }
        }
        Ok(())
    }

    /// "or paste it": the key on the clipboard, read once.
    fn paste_key(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        self.file_problem = None;
        match text
            .as_deref()
            .map(|text| files::ssh_key("The clipboard", text))
        {
            Some(Ok(text)) => {
                self.key = Key::Kept {
                    name: "pasted key".into(),
                    text: Some(text),
                };
            }
            Some(Err(why)) => self.file_problem = Some((Row::Key, why.into())),
            None => {
                self.file_problem = Some((Row::Key, "The clipboard holds no text.".into()));
            }
        }
        self.edited(cx);
        cx.notify();
    }

    /// Connects with what is typed; saved only once the server accepts it,
    /// and its secrets kept then. If it fails, checked in place, and
    /// nothing saved.
    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Connecting { .. }) {
            return;
        }
        let typed = match self.typed(cx) {
            Ok(typed) => typed,
            Err(why) => return self.invalid(why, cx),
        };
        // Copied once to reach the IO thread; dropped after saving.
        let typed_in = |field: &Entity<TextField>| -> Option<Box<str>> {
            let text = field.read(cx).text();
            (!text.is_empty()).then(|| text.into())
        };
        let attempt = Attempt {
            engine: self.engine,
            // The attempt's own copy: the sheet may be edited meanwhile.
            editing: self.editing.clone(),
            password: typed_in(&self.password),
            passphrase: typed_in(&self.ssh_passphrase),
            key_file: match &self.key {
                Key::Kept {
                    text: Some(text), ..
                } => Some(text.clone()),
                _ => None,
            },
            tls_key: self.client.as_ref().and_then(|c| c.key.clone()),
            keep_password: typed.password == PasswordFrom::System,
            typed,
        };
        let task = cx.spawn(async move |form, cx| attempt.run(form, cx).await);
        self.state = State::Connecting { _task: task };
        cx.notify();
    }

    /// It didn't connect: checked step by step, in place.
    fn failed(&mut self, request: TestRequest, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let check = cx.new(|cx| TestScreen::start(request, appearance, cx).compact());
        let events = cx.subscribe(&check, |form, _, event: &TestEvent, cx| match event {
            TestEvent::Trust {
                host,
                port,
                fingerprint,
            } => {
                // Copied into the job on the store's thread.
                let (host, port, fingerprint) = (host.clone(), *port, fingerprint.clone());
                cx.global::<Local>().send(move |store| {
                    // A key that couldn't be stored is asked about again.
                    store.trust_host_key(&host, port, &fingerprint).ok();
                });
                // The store's jobs run in order: the next try reads it.
                form.state = State::Idle;
                form.connect(cx);
            }
            TestEvent::Retry | TestEvent::SaveAndOpen => {
                form.state = State::Idle;
                form.connect(cx);
            }
            TestEvent::Back => {}
        });
        let follow = cx.observe(&check, |form, _, cx| {
            form.scroll.scroll_to_bottom();
            cx.notify();
        });
        self.state = State::Failed {
            check,
            _events: events,
            _follow: follow,
        };
        // The check is under the fields: brought into view.
        self.scroll.scroll_to_bottom();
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
        self.state = State::Connecting { _task: task };
        cx.notify();
    }

    fn invalid(&mut self, why: Box<str>, cx: &mut Context<Self>) {
        self.state = State::Invalid(why);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }
}

/// One press of Connect, owned for the task that carries it out.
struct Attempt {
    typed: Typed,
    engine: Engine,
    editing: Option<SavedConnection>,
    /// Typed or chosen now; the rest come from where they are kept.
    password: Option<Box<str>>,
    passphrase: Option<Box<str>>,
    key_file: Option<Box<str>>,
    tls_key: Option<Box<str>>,
    /// Keep the password once accepted.
    keep_password: bool,
}

impl Attempt {
    /// The secrets to sign in with: what was typed or chosen now, else
    /// those kept for the connection being edited. A copy for each try.
    fn credentials(&self) -> Credentials {
        let given = |secret: &Option<Box<str>>| {
            secret
                .as_deref()
                .map(|secret| Password::Given(secret.into()))
        };
        let kept = self
            .editing
            .as_ref()
            .map_or_else(|| Credentials::password(Password::None), Credentials::of);
        Credentials {
            password: given(&self.password).unwrap_or(kept.password),
            passphrase: given(&self.passphrase).unwrap_or(kept.passphrase),
            key_file: given(&self.key_file).unwrap_or(kept.key_file),
            tls_key: given(&self.tls_key).unwrap_or(kept.tls_key),
        }
    }

    /// Connects; if it fails, the step-by-step check says where. Saved
    /// only once connected, with its certificates, and its secrets kept
    /// then.
    async fn run(self, form: WeakEntity<ConnectionForm>, cx: &mut AsyncApp) {
        let ready = cx.update(|cx| windows::prepared(self.typed.target(), cx));
        let target = ready.await;
        // The target goes to the IO thread; the check may need it again.
        let opening =
            cx.update(|cx| Connection::open(cx.global::<Io>(), target.clone(), self.credentials()));
        let Ok(connection) = opening.await else {
            let request = TestRequest {
                credentials: self.credentials(),
                target,
                engine: self.engine,
                protection: self.typed.environment.protection,
                editing: self.editing.is_some(),
            };
            form.update(cx, |form, cx| form.failed(request, cx)).ok();
            return;
        };
        let Self {
            typed,
            engine,
            editing,
            password,
            passphrase,
            key_file,
            tls_key,
            keep_password,
        } = self;
        let id = editing.as_ref().map(|saved| saved.id);
        let new = id.is_none();
        let client_certificate = typed.files.client_cert.is_some();
        let saving = cx.update(|cx| {
            cx.global::<Local>().ask(move |store| {
                let id = store.save_connection(id, &typed.settings(engine))?;
                store.set_tls_files(id, &typed.files)?;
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
            failed => {
                let why: Box<str> = match failed {
                    Some(Err(error)) => {
                        format!("Connected, but it couldn't be saved: {error}").into()
                    }
                    _ => "Connected, but Sequelizer's own file isn't available to save it.".into(),
                };
                form.update(cx, |form, cx| {
                    form.state = State::NotSaved(why);
                    form.scroll.scroll_to_bottom();
                    cx.notify();
                })
                .ok();
                return;
            }
        };
        let keep = [
            (
                db::account_for(saved.id),
                password.filter(|_| keep_password),
            ),
            (db::passphrase_account_for(saved.id), passphrase),
            (db::key_file_account_for(saved.id), key_file),
            (db::tls_key_account_for(saved.id), tls_key),
        ];
        for (account, secret) in keep {
            let Some(secret) = secret else { continue };
            let keeping = cx.update(|cx| db::keep_secret(cx.global::<Io>(), account, secret));
            // Not kept: the window asks for it next time, and keeps it then.
            keeping.await.ok();
        }
        if !new {
            // An edit may leave secrets the connection no longer reads.
            let unused = db::unused_accounts(&saved, client_certificate);
            let forgetting = cx.update(|cx| db::forget_secrets(cx.global::<Io>(), unused));
            // Not forgotten: unread, and gone with the connection when it is.
            forgetting.await.ok();
        }
        form.update(cx, |_, cx| {
            cx.emit(FormEvent::Opened {
                saved: Box::new(saved),
                connection: Box::new(connection),
                new,
            });
        })
        .ok();
    }
}

/// A field for plain text.
fn plain_field(
    text: &str,
    placeholder: &'static str,
    appearance: Appearance,
    cx: &mut App,
) -> Entity<TextField> {
    cx.new(|cx| {
        let mut field = TextField::new(text, cx).with_placeholder(placeholder);
        field.set_appearance(appearance, cx);
        field
    })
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
            "Sequelizer hasn’t met this SSH server before. Check the fingerprint with whoever runs the bastion, then trust it.",
        ),
        ConnectProblem::SshHostChanged => (
            "The bastion’s key has changed".into(),
            "It doesn’t match the key you trusted for this bastion. It may have been rebuilt, or something may be in the middle. Trust the new key only once whoever runs the bastion confirms its fingerprint.",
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

/// The sheet's width, as the board draws it.
const SHEET: f32 = 760.;
/// Space between and inside the sections.
const GAP: f32 = 18.;
/// The label column of a file's row.
const FILE_LABEL: f32 = 220.;

impl Render for ConnectionForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .id("sheet")
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &CloseSheet, _, cx| cx.emit(FormEvent::Cancelled)))
            .occlude()
            .w(px(SHEET))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .body()
            .child(self.head(palette, cx))
            .child(
                div()
                    .id("sheet-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .child(self.general(palette, cx))
                    .child(self.tls_section(palette, cx))
                    .child(self.tunnel_section(palette, cx))
                    .child(self.saved_as(palette, cx))
                    .children(self.outcome(palette)),
            )
            .child(self.foot(palette, cx))
    }
}

impl ConnectionForm {
    /// The sheet's title, the engine, and the way to fill it from a URL.
    fn head(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(20.))
            .py(px(14.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(div().title().child(self.title()))
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(self.engine.display_name()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Paste a URL into Host to fill this in"),
            )
            .child(
                crate::ui::icon_button("sheet-close", Icon::Close, palette.muted, palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
            )
    }

    /// Where the database is, the login, and its password.
    fn general(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        section(palette, "General")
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
                (1., self.password_picker(palette, cx).into_any_element()),
            ]))
    }

    /// The mode, and the files chosen for it.
    fn tls_section(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let mode = segmented(
            palette,
            "sheet-tls",
            TlsMode::ALL.map(|mode| {
                let name = match mode {
                    TlsMode::Off => "Off",
                    TlsMode::Require => "Require",
                    TlsMode::Verify => "Verify full",
                };
                (mode, name, None)
            }),
            self.tls,
            cx,
            |form, tls, _, cx| {
                form.tls = tls;
                form.chosen.tls = true;
                form.edited(cx);
                cx.notify();
            },
        );
        let ca = self.ca.as_ref().map(|file| {
            kept_chip(&file.name, palette)
                .child(remove("remove-ca", palette, cx, |form| form.ca = None))
        });
        let client = self.client.as_ref().map(|client| {
            kept_chip(&client.cert.name, palette).child(remove(
                "remove-client",
                palette,
                cx,
                |form| form.client = None,
            ))
        });
        section(palette, "TLS")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label(palette, "Mode"))
                    .child(div().flex().child(mode))
                    .child(note_text(palette, self.tls.display_name())),
            )
            .child(self.file_row(
                palette,
                cx,
                Row::Ca,
                (
                    "Server's CA certificate",
                    "Needed for Verify full when the system doesn't know its CA",
                ),
                ca,
                "Choose file…",
            ))
            .child(self.file_row(
                palette,
                cx,
                Row::Client,
                (
                    "Client certificate and key",
                    "Only if the server asks for one",
                ),
                client,
                "Choose files…",
            ))
    }

    /// A file's row: what it is for, the file kept (or None), and the
    /// button to choose one; what was wrong with the last one chosen, under
    /// it.
    fn file_row(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
        row: Row,
        (what, when): (&'static str, &'static str),
        kept: Option<Div>,
        choose: &'static str,
    ) -> Div {
        let id = match row {
            Row::Ca => "choose-ca",
            Row::Client => "choose-client",
            Row::Key => "choose-key",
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
                    .child(
                        div()
                            .w(px(FILE_LABEL))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(div().small().medium().child(what))
                            .child(div().caption().text_color(rgb(palette.muted)).child(when)),
                    )
                    .child(kept.unwrap_or_else(|| {
                        div().small().text_color(rgb(palette.muted)).child("None")
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new(id, choose)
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
        (*on == row).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .small()
                .text_color(rgb(palette.danger))
                .child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                // Shown text is owned by the element.
                .child(SharedString::from(why.to_string()))
        })
    }

    /// The bastion, its login, and the key it signs in with.
    fn tunnel_section(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let toggle = div()
            .id("use-tunnel")
            .flex()
            .items_center()
            .gap(px(6.))
            .small()
            .cursor_pointer()
            .child(check_box(self.tunnel, palette))
            .child("Use a tunnel")
            .on_click(cx.listener(|form, _, _, cx| {
                form.tunnel = !form.tunnel;
                form.edited(cx);
                cx.notify();
            }));
        let head = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(caption(palette, "SSH tunnel"))
            .child(toggle);
        let section = div().flex().flex_col().gap(px(S3)).child(head);
        if !self.tunnel {
            return section.child(note_text(
                palette,
                "Through a bastion, when the database isn't reachable from this Mac.",
            ));
        }
        let key: Div = match &self.key {
            Key::Agent => div()
                .small()
                .text_color(rgb(palette.muted))
                .child("None: ssh-agent signs in"),
            Key::File(path) => kept_chip(path, palette).child(
                div()
                    .text_color(rgb(palette.muted))
                    .child("· read from its file"),
            ),
            Key::Kept { name, .. } => {
                kept_chip(name, palette).child(remove("remove-key", palette, cx, |form| {
                    form.key = Key::Agent;
                }))
            }
        };
        let uses_key = !matches!(self.key, Key::Agent);
        section
            .child(row([
                (1., labeled(palette, "Bastion", &self.bastion)),
                (1., labeled(palette, "User", &self.ssh_user)),
            ]))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label(palette, "Key"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(S2))
                            .child(key)
                            .child(
                                Button::new("choose-key", "Choose file…")
                                    .small()
                                    .render(palette)
                                    .on_click(
                                        cx.listener(|_, _, _, cx| Self::choose(Row::Key, cx)),
                                    ),
                            )
                            .child(
                                Button::new("paste-key", "or paste it")
                                    .kind(Kind::Quiet)
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(|form, _, _, cx| form.paste_key(cx))),
                            ),
                    )
                    .children(self.problem_on(Row::Key, palette)),
            )
            .when(uses_key, |d| {
                d.child(row([
                    (1., labeled(palette, "Passphrase, if it has one", &self.ssh_passphrase)),
                    (1., div().into_any_element()),
                ]))
            })
            .child(note_text(
                palette,
                format!(
                    "The bastion's key is checked against the keys you trusted here, and asked about the first time. A key copied in is kept in {}, with its passphrase.",
                    crate::secrets::STORE_NAME
                ),
            ))
    }

    /// The name people will know it by, its environment, and its database.
    fn saved_as(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let environment = segmented(
            palette,
            "sheet-environment",
            self.environments
                .iter()
                .map(|e| (e.id, e.name.to_string(), Some(palette.hue(e.hue)))),
            self.environment.id,
            cx,
            |form, id, _, cx| {
                if let Some(picked) = form.environments.iter().find(|e| e.id == id) {
                    // The sheet's pick, kept apart from the list it came from.
                    form.environment = picked.clone();
                    form.chosen.environment = true;
                }
                form.edited(cx);
                cx.notify();
            },
        );
        let note = if self.environment.is_protected() {
            "Protected: marked in red everywhere, and the assistant starts out only suggesting SQL; it runs nothing."
        } else if self.chosen.environment {
            "The assistant may run reads here, in a read-only session. You can change that for this connection later."
        } else {
            "Guessed from the names typed; pick another if it's wrong."
        };
        section(palette, "Saved as")
            // With no database saved yet there is nothing to join.
            .when(!self.groups.is_empty(), |d| {
                d.child(self.database_picker(palette, cx))
            })
            .child(row([
                (1., labeled(palette, "Name", &self.name)),
                (
                    2.,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(label(palette, "Environment"))
                        .child(div().flex().child(environment))
                        .into_any_element(),
                ),
            ]))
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
            ],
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
            None => "A database of its own, named after the database above. Add its other environments to it later, and they share what is learned about it.".to_owned(),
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

    /// What the last try found: the check in place, or why it can't go.
    fn outcome(&self, palette: &Palette) -> Option<AnyElement> {
        let said = |text: &str, color: u32| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(color))
                .child(icon(Icon::Alert, ICON_SMALL, color))
                // Shown text is owned by the element.
                .child(SharedString::from(text.to_owned()))
                .into_any_element()
        };
        match &self.state {
            State::Idle | State::Connecting { .. } => None,
            State::Failed { check, .. } => Some(check.clone().into_any_element()),
            State::NotSaved(why) => Some(said(why, palette.warning)),
            State::Invalid(why) => Some(said(why, palette.danger)),
        }
    }

    /// What happens on Connect, Forget apart on the left when editing, and
    /// the way forward on the right.
    fn foot(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let busy = matches!(self.state, State::Connecting { .. });
        let connect = match (&self.state, busy) {
            (_, true) => "Connecting…",
            (State::Failed { .. }, false) => "Try again",
            _ => "Connect",
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(20.))
            .py(px(S3))
            .border_t_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.input))
            .when(self.editing.is_some(), |d| {
                d.child(
                    Button::new("forget", "Forget connection")
                        .kind(Kind::Quiet)
                        .small()
                        .disabled(busy)
                        .render(palette)
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|form, _, _, cx| form.forget(cx)))
                        }),
                )
            })
            .child(
                div()
                    .flex_1()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Saved once it connects. Files are copied in; the originals aren't read again."),
            )
            .child(
                Button::new("cancel", "Cancel")
                    .render(palette)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
            )
            .child(
                Button::new("connect", connect)
                    .kind(Kind::Primary)
                    .disabled(busy)
                    .render(palette)
                    .when(!busy, |d| d.on_click(cx.listener(|form, _, _, cx| form.connect(cx)))),
            )
    }
}

/// A section of the sheet, under its caption.
fn section(palette: &Palette, name: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(caption(palette, name))
}

/// A section's name, small and quiet over it.
fn caption(palette: &Palette, name: &'static str) -> Div {
    div()
        .caption()
        .semibold()
        .text_color(rgb(palette.muted))
        .child(name)
}

/// A file copied in: its name, and that it is.
fn kept_chip(name: &str, palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(S2))
        .py(px(3.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.input))
        .small()
        .child(icon(Icon::File, ICON_SMALL, palette.muted))
        // Shown text is owned by the element.
        .child(
            div()
                .mono()
                .semibold()
                .child(SharedString::from(name.to_owned())),
        )
        .child(
            div()
                .text_color(rgb(palette.muted))
                .child("· copied into Sequelizer"),
        )
}

/// Remove, at the end of a file's chip.
fn remove(
    id: &'static str,
    palette: &Palette,
    cx: &Context<ConnectionForm>,
    clear: fn(&mut ConnectionForm),
) -> impl IntoElement {
    div()
        .id(id)
        .cursor_pointer()
        .text_color(rgb(palette.accent))
        .child("Remove")
        .on_click(cx.listener(move |form, _, _, cx| {
            clear(form);
            form.file_problem = None;
            form.edited(cx);
            cx.notify();
        }))
}

/// A box ticked or not.
fn check_box(on: bool, palette: &Palette) -> Div {
    div()
        .size(px(14.))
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

    use super::{explain, host_and_port, is_address};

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
    #[test]
    fn a_bastion_is_read_with_or_without_its_port() {
        assert_eq!(
            host_and_port("bastion", 22).unwrap(),
            ("bastion".into(), 22)
        );
        assert_eq!(
            host_and_port(" b.internal:2222 ", 22).unwrap(),
            ("b.internal".into(), 2222)
        );
        assert_eq!(
            host_and_port("[::1]:2200", 22).unwrap(),
            ("::1".into(), 2200)
        );
        assert_eq!(
            host_and_port("fe80::1", 22).unwrap(),
            ("fe80::1".into(), 22)
        );
        assert!(host_and_port("b:port", 22).is_err());
        assert!(host_and_port("[::1", 22).is_err());
        assert!(host_and_port("", 22).is_err());
    }

    #[test]
    fn only_a_whole_address_in_host_is_read_into_the_fields() {
        assert!(is_address("postgres://sam@db/orders"));
        assert!(is_address("host=db dbname=orders"));
        assert!(is_address("sam@db-stg:5432/orders"));
        assert!(!is_address("db-stg.internal"));
        assert!(!is_address("127.0.0.1"));
    }
}
