//! A new connection, an edit of a saved one, or a copy of one: what the
//! person types and picks, and what Connect and Test do with it. Drawn by
//! `form_view.rs` and `save_as.rs`.
//!
//! There are two ways in, a tab each, and each is whole: an address, read
//! into the fields as it is typed, or the fields themselves; what both need
//! (the password, a lake's key, a bastion) is on both. Connect connects first and saves only once the server accepts
//! it; a failure is taken again step by step in place, and nothing is
//! saved. Passwords, passphrases and keys go from here to the IO thread
//! and into the secrets only after the server accepts them. The store
//! never sees one; it keeps the certificates.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, AsyncApp, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Pixels, Point, ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
    point, px,
};
use sequelizer_engine::address::ServerAddress;
use sequelizer_engine::pasted;
use sequelizer_engine::storage::StoreKeys;
use sequelizer_engine::way::Way;
use sequelizer_engine::{
    AiAccess, ConnectProblem, Engine, Hue, Protection, Route, SshKey, TlsMode,
};
use sequelizer_store::{
    ConnectionSettings, Environment, Group, Joining, KeptFile, PasswordFrom, SavedConnection,
    TlsFiles,
};

use super::cloud::CloudFields;
use super::file::{FileFields, file_address};
use super::jump::JumpFields;
use super::lake::{LakeFields, address_hint};
use super::steps::{Check, CheckEvent, Who};
use super::store::StoreFields;
use super::through::{ThroughFields, Via};
use super::{files, guess};
use crate::db::{
    self, Connection, Credentials, FileTarget, LakeTarget, Password, Target, TlsCopies,
};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::windows;

/// What the form tells the page.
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
    /// An environment was added: the page's list is out of date.
    EnvironmentAdded,
}

/// Room kept over a field brought into view: its label's; half of it under.
const AROUND: f32 = 32.;

/// The two ways to say where the database is. Each is whole: whatever is
/// needed is on the one shown, and never on the other (the person asked,
/// 2026-12-25), so nobody has to put two tabs together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Its address, pasted.
    Url,
    /// Its parts, filled in.
    Details,
}

/// The pickers: which environment, of which connection; and, in
/// Kubernetes, the cluster's context and namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Environment,
    Database,
    Context,
    Namespace,
}

/// How the bastion is signed in to.
pub(super) enum Key {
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
    /// The SSH user's password.
    Password,
}

impl Key {
    /// How `route` signs in; ssh-agent with no route.
    fn of(route: Option<&Route>) -> Self {
        match route.map(|r| &r.key) {
            // The form keeps its own copy of the name.
            Some(SshKey::File(path)) => Self::File(path.clone()),
            Some(SshKey::Kept(name)) => Self::Kept {
                name: name.clone(),
                text: None,
            },
            Some(SshKey::Password) => Self::Password,
            Some(SshKey::Agent) | None => Self::Agent,
        }
    }
}

/// A client certificate, kept, and its key when chosen now (`None`: the
/// one already kept).
pub(super) struct Client {
    pub(super) cert: KeptFile,
    key: Option<Box<str>>,
}

/// What the person chose, rather than what follows from the names typed.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Chosen {
    /// The encryption (or a URL's `sslmode` did); else it follows the
    /// host: off on this Mac, verified elsewhere.
    tls: bool,
    /// The environment; else it follows the host's and database's names.
    pub(super) environment: bool,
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
pub(super) enum Row {
    Ca,
    Client,
    Key,
}

/// A connection already saved, for "which connection is it part of".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Database {
    pub id: i64,
    pub name: Box<str>,
    /// It has one environment.
    pub alone: bool,
    /// Its environments and how many tables it has, in words.
    pub detail: SharedString,
}

/// Where the form is.
pub(super) enum State {
    Idle,
    Connecting {
        who: Who,
        _task: Task<()>,
    },
    /// Taken step by step, in place: a connect that failed, or Test.
    Checked {
        check: Entity<Check>,
        /// Test was pressed, rather than Connect having failed.
        test: bool,
        _events: Subscription,
        /// Redrawn as the steps come in: the password's field is marked
        /// when that is what was turned down.
        _follow: Subscription,
    },
    /// Connected, but it couldn't be saved.
    NotSaved(Box<str>),
    /// The form cannot be used as it is, and this says why.
    Invalid(Box<str>),
}

pub struct Form {
    pub(super) engine: Engine,
    /// Nothing is saved yet: the page has no list beside the form.
    pub(super) first: bool,
    /// Said over the form in place of its title: "Add an environment of
    /// orders".
    pub(super) heading: Option<SharedString>,
    /// What other saved connections' work is kept under: each its own.
    pub(super) taken: Vec<Box<str>>,
    /// The saved connection being edited, if any.
    pub(super) editing: Option<SavedConnection>,
    pub(super) tab: Tab,
    pub(super) url: Entity<TextField>,
    /// Why the URL typed can't be read.
    pub(super) url_problem: Option<SharedString>,
    /// What a new connection is called; one saved is renamed on its page.
    pub(super) name: Entity<TextField>,
    pub(super) host: Entity<TextField>,
    pub(super) port: Entity<TextField>,
    pub(super) database: Entity<TextField>,
    pub(super) user: Entity<TextField>,
    /// What a lake needs besides.
    pub(super) lake: LakeFields,
    pub(super) file: FileFields,
    /// How files in a store are reached, for a lake or a file.
    pub(super) store: StoreFields,
    pub(super) password: Entity<TextField>,
    /// Kept by Sequelizer once the server accepts it, or asked each time.
    /// (`password_source` says which it is where a cloud vouches.)
    pub(super) password_from: PasswordFrom,
    /// The cloud that vouches for the login instead.
    pub(super) cloud: CloudFields,
    pub(super) tls: TlsMode,
    /// What the person chose, rather than what follows from the names.
    pub(super) chosen: Chosen,
    /// The certificates' rows are shown.
    pub(super) certificates: bool,
    pub(super) ca: Option<KeptFile>,
    pub(super) client: Option<Client>,
    /// What is on the way, as picked (`via` says whether it can be).
    pub(super) picked_via: Via,
    /// What anything but a bastion asks for.
    pub(super) through: ThroughFields,
    /// The picker a press outside it closed last, and where that was.
    pressed_out: Option<(Menu, Point<Pixels>)>,
    /// The bastion's host.
    pub(super) bastion: Entity<TextField>,
    pub(super) bastion_port: Entity<TextField>,
    pub(super) ssh_user: Entity<TextField>,
    pub(super) key: Key,
    /// The bastion before it, if there is one.
    pub(super) jump: JumpFields,
    /// The key's passphrase: typed, or empty for the one kept.
    pub(super) ssh_passphrase: Entity<TextField>,
    /// What went wrong choosing a file, and on which row.
    pub(super) file_problem: Option<(Row, Box<str>)>,
    /// The person's environments, in pipeline order, and the one picked.
    pub(super) environments: Vec<Environment>,
    pub(super) environment: Environment,
    /// The databases saved so far.
    pub(super) databases: Box<[Database]>,
    /// The database it is another environment of; `None` makes a new one.
    pub(super) group: Option<i64>,
    /// A read replica of another connection in that database.
    replica: bool,
    /// The picker open under the fields.
    pub(super) menu: Option<Menu>,
    /// Find or add an environment.
    pub(super) env_query: Entity<TextField>,
    /// How careful a new environment is.
    pub(super) new_kind: Protection,
    /// The colour picked for an environment being added; `None`: the
    /// first one free.
    pub(super) new_hue: Option<Hue>,
    /// Why the environment typed couldn't be added.
    pub(super) env_problem: Option<SharedString>,
    pub(super) state: State,
    reading: Reading,
    /// The fields' events, kept to stay subscribed.
    _fields: Vec<Subscription>,
    /// What the address pasted left out, asked for under it.
    pub(super) left_out: LeftOut,
    /// How far the fields are scrolled.
    pub(super) scroll: ScrollHandle,
    /// The field to go to once it is drawn.
    pub(super) wants_keyboard: Option<FocusHandle>,
    /// Every field typed in, to bring the one with the keyboard into view.
    fields: Vec<Entity<TextField>>,
    /// Their focus, listened to from the first time the form is drawn.
    watched: Vec<Subscription>,
}

/// What an address didn't say that connecting needs. It stays asked for
/// once typed, or the field would go from under the cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct LeftOut {
    pub(super) database: bool,
    pub(super) user: bool,
}

/// The settings as typed, owned so they can go to the store's thread.
struct Typed {
    /// The one picked.
    engine: Engine,
    /// What its work is kept under.
    name: Box<str>,
    /// What a connection of its own is called.
    called: Box<str>,
    host: Box<str>,
    port: u16,
    database: Box<str>,
    user: Box<str>,
    tls: TlsMode,
    environment: Environment,
    ai_access: AiAccess,
    way: Option<Way>,
    group: Option<i64>,
    replica: bool,
    password: PasswordFrom,
    files: TlsFiles,
    lake: Option<LakeTarget>,
    file: Option<FileTarget>,
    keys: Option<StoreKeys>,
}

impl Typed {
    /// `engine` is the one that answered, which may not be the one picked.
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
            way: self.way.as_ref(),
            joining: match self.group {
                Some(id) => Joining::Group(id),
                None => Joining::New(&self.called),
            },
            replica: self.replica,
            password: &self.password,
            lake: self.lake.as_ref().map(|lake| &lake.place),
            file: self.file.as_ref().map(|file| &*file.path),
            keys: self.keys.as_ref(),
        }
    }

    /// Where to connect, with the files as chosen now; the bastion's
    /// trusted keys are added just before connecting
    /// (`windows::prepared`).
    fn target(&self) -> Target {
        // The target travels to the IO thread on its own.
        let bytes = |file: &KeptFile| Arc::from(&*file.pem);
        Target {
            server: self.engine,
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            tls: self.tls.into(),
            way: self.way.clone(),
            helpers: None,
            login: match &self.password {
                PasswordFrom::Cloud(login) => Some(Arc::new(login.clone())),
                PasswordFrom::System | PasswordFrom::Ask => None,
            },
            trusted_hosts: Box::default(),
            lake: self.lake.clone().map(Arc::new),
            file: self.file.clone(),
            keys: self.keys.clone().map(Arc::new),
            tls_files: TlsCopies {
                saved: None,
                ca: self.files.ca.as_ref().map(bytes),
                client_cert: self.files.client_cert.as_ref().map(bytes),
            },
        }
    }
}

impl EventEmitter<FormEvent> for Form {}

impl Focusable for Form {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.is_one_place() {
            return self.file.path.read(cx).focus_handle(cx);
        }
        match self.tab {
            Tab::Url => self.url.read(cx).focus_handle(cx),
            Tab::Details if self.is_file() => self.lake.path.read(cx).focus_handle(cx),
            Tab::Details => self.host.read(cx).focus_handle(cx),
        }
    }
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Form")
            .field("editing", &self.editing.as_ref().map(|s| s.id))
            .finish_non_exhaustive()
    }
}

/// The field an address is pasted in.
fn address_field(engine: Engine, cx: &mut App) -> Entity<TextField> {
    let hint = address_hint(engine);
    cx.new(|cx| TextField::new("", cx).mono().with_placeholder(hint))
}

/// The database's field: the one its engine always has stands in it.
fn database_field(text: &str, engine: Engine, cx: &mut App) -> Entity<TextField> {
    plain(text, engine.usual_database().unwrap_or_default(), cx)
}

/// A field for plain text.
pub(super) fn plain(
    text: &str,
    placeholder: impl Into<SharedString>,
    cx: &mut App,
) -> Entity<TextField> {
    cx.new(|cx| TextField::new(text, cx).with_placeholder(placeholder))
}

/// A field for a secret: dots; when editing, empty means the one kept.
pub(super) fn secret(editing: bool, cx: &mut App) -> Entity<TextField> {
    let hint = if editing { "Unchanged" } else { "" };
    cx.new(|cx| TextField::new("", cx).secret().with_placeholder(hint))
}

/// The bastion's fields: its host, port and user, and the key's
/// passphrase.
fn tunnel_fields(
    route: Option<&Route>,
    editing: bool,
    cx: &mut App,
) -> (
    Entity<TextField>,
    Entity<TextField>,
    Entity<TextField>,
    Entity<TextField>,
) {
    let port = route.map_or_else(String::new, |r| r.port.to_string());
    (
        plain(route.map_or("", |r| &r.host), "", cx),
        plain(&port, "22", cx),
        plain(route.map_or("", |r| &r.user), "", cx),
        secret(editing, cx),
    )
}

impl Reading {
    /// The files kept for one that is saved are read as the form opens.
    fn begun(saved: Option<&SavedConnection>, cx: &Context<Form>) -> Self {
        if let Some(saved) = saved {
            // Detached: it only fills the form, and does nothing once the
            // form is gone.
            Form::load_files(saved.id, cx).detach();
        }
        Self {
            files: usize::from(saved.is_some()),
            then_connect: false,
        }
    }
}

impl Chosen {
    /// Everything saved was chosen.
    const fn of(saved: Option<&SavedConnection>) -> Self {
        Self {
            tls: saved.is_some(),
            environment: saved.is_some(),
        }
    }
}

/// Whether the password typed is to be kept, as it was; it is until said
/// otherwise, also after a cloud's login.
fn kept_or_asked(saved: Option<&SavedConnection>) -> PasswordFrom {
    match saved.map(|saved| &saved.password) {
        Some(PasswordFrom::Ask) => PasswordFrom::Ask,
        _ => PasswordFrom::System,
    }
}

/// A new connection starts in the first shared environment until its names
/// say otherwise.
fn environment_of(saved: Option<&SavedConnection>, all: &[Environment]) -> Environment {
    saved.map_or_else(|| guess::first_shared(all), |s| s.environment.clone())
}

impl Form {
    /// A form for a new connection, or for editing `editing`.
    pub fn new(
        editing: Option<SavedConnection>,
        environments: Vec<Environment>,
        databases: Vec<Database>,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let engine = editing.as_ref().map_or(Engine::Postgres, |s| s.engine);
        let saved = editing.as_ref();
        let port = saved.map_or_else(String::new, |s| s.port.to_string());
        let (url, name) = (address_field(engine, cx), plain("", "", cx));
        let host = plain(saved.map_or("", |s| &s.host), "", cx);
        let port = plain(&port, engine.default_port().to_string(), cx);
        let database = database_field(saved.map_or("", |s| &s.database), engine, cx);
        let user = plain(saved.map_or("", |s| &s.user), "", cx);
        let password = secret(saved.is_some(), cx);
        let way = saved.and_then(|s| s.way.as_ref());
        let route = way.and_then(Way::bastion);
        let (bastion, bastion_port, ssh_user, ssh_passphrase) =
            tunnel_fields(route, saved.is_some(), cx);
        let (key, picked_via) = (Key::of(route), Via::of(way));
        let (lake, store) = (LakeFields::new(saved, cx), StoreFields::new(saved, cx));
        let (file, cloud) = (
            FileFields::new(saved, engine, cx),
            CloudFields::new(saved, cx),
        );
        let (jump, through) = (JumpFields::new(route, cx), ThroughFields::new(way, cx));
        let env_query = plain("", "Find or add an environment", cx);

        let fields: Vec<Entity<TextField>> = [
            &name,
            &host,
            &port,
            &database,
            &user,
            &password,
            &bastion,
            &bastion_port,
            &ssh_user,
            &ssh_passphrase,
        ]
        .into_iter()
        .chain(lake.fields())
        .chain(store.fields())
        .chain(cloud.fields())
        .chain(jump.fields())
        .chain(through.fields())
        .chain([&file.path])
        // An entity handle is a cheap reference.
        .cloned()
        .collect();
        let subscriptions = Self::listen(&fields, &url, &env_query, cx);
        let reading = Reading::begun(saved, cx);

        let form = Self {
            engine,
            first,
            taken: Vec::new(),
            heading: None,
            tab: saved.map_or(Tab::Url, |_| Tab::Details),
            url,
            url_problem: None,
            password_from: kept_or_asked(saved),
            cloud,
            tls: saved.map_or_else(TlsMode::default, |s| s.tls),
            chosen: Chosen::of(saved),
            certificates: false,
            ca: None,
            client: None,
            environment: environment_of(saved, &environments),
            environments,
            group: saved.map(|s| s.group.id),
            replica: saved.is_some_and(|s| s.replica),
            databases: databases.into(),
            menu: None,
            pressed_out: None,
            env_query,
            new_kind: Protection::Shared,
            new_hue: None,
            env_problem: None,
            key,
            jump,
            editing,
            name,
            host,
            port,
            database,
            user,
            lake,
            file,
            store,
            password,
            picked_via,
            through,
            bastion,
            bastion_port,
            ssh_user,
            ssh_passphrase,
            file_problem: None,
            state: State::Idle,
            reading,
            _fields: subscriptions,
            left_out: LeftOut::default(),
            scroll: ScrollHandle::new(),
            wants_keyboard: None,
            fields,
            watched: Vec::new(),
        };
        form.name_follows(cx);
        form
    }

    /// Hears the fields: anything typed makes the last result stale, a
    /// URL is read into the others, and return connects.
    fn listen(
        plain: &[Entity<TextField>],
        url: &Entity<TextField>,
        env_query: &Entity<TextField>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let typed = plain.iter().map(|field| {
            cx.subscribe(field, |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => form.edited(cx),
                FieldEvent::Submit => form.connect(cx),
            })
        });
        let mut subscriptions: Vec<Subscription> = typed.collect();
        subscriptions.push(
            cx.subscribe(url, |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => form.url_typed(cx),
                FieldEvent::Submit => form.connect(cx),
            }),
        );
        subscriptions.push(cx.subscribe(
            env_query,
            |form, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed => {
                    form.env_problem = None;
                    cx.notify();
                }
                FieldEvent::Submit => form.environment_submitted(cx),
            },
        ));
        subscriptions
    }

    /// The files kept for saved connection `id`, read for the form.
    fn load_files(id: i64, cx: &Context<Self>) -> Task<()> {
        let reading = cx.global::<Local>().ask(move |store| store.tls_files(id));
        cx.spawn(async move |form, cx| {
            let Some(Ok(files)) = reading.await else {
                form.update(cx, Form::read_one).ok();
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
                form.certificates = form.ca.is_some() || form.client.is_some();
                form.read_one(cx);
            })
            .ok();
        })
    }

    /// `SEQUELIZER_DEV_OPEN`, `SEQUELIZER_DEV_ARRIVE` and
    /// `SEQUELIZER_DEV_PRESS=connect`: types `url` into the URL field and
    /// presses Connect once any files are read; `SEQUELIZER_DEV_SSH` and
    /// `SEQUELIZER_DEV_TLS_CA` fill the tunnel and the CA file. For
    /// development, never in normal use.
    pub fn drive(&mut self, url: &str, connect: bool, cx: &mut Context<Self>) {
        self.url.update(cx, |field, cx| field.set_text(url, cx));
        // The field's change event arrives after this update; read now so
        // Connect below sees the filled fields.
        self.url_typed(cx);
        // SEQUELIZER_DEV_SSH=user@host:port[:key file]: the tunnel, the
        // URL's host being the database's as the bastion sees it.
        if let Some((user, rest)) = crate::switches::var("SEQUELIZER_DEV_SSH")
            .ok()
            .as_deref()
            .and_then(|spec| spec.split_once('@'))
        {
            let mut parts = rest.splitn(3, ':');
            let (host, port, key) = (parts.next(), parts.next(), parts.next());
            self.picked_via = Via::Bastion;
            self.ssh_user.update(cx, |f, cx| f.set_text(user, cx));
            self.bastion
                .update(cx, |f, cx| f.set_text(host.unwrap_or_default(), cx));
            self.bastion_port
                .update(cx, |f, cx| f.set_text(port.unwrap_or("22"), cx));
            match key {
                Some("password") => self.ssh_by_password(cx),
                Some(key) => self.take_files(Row::Key, vec![PathBuf::from(key)], cx),
                None => {}
            }
            if let Ok(passphrase) = crate::switches::var("SEQUELIZER_DEV_SSH_PASSPHRASE") {
                self.ssh_passphrase
                    .update(cx, |f, cx| f.set_text(&passphrase, cx));
            }
        }
        self.drive_cloud(cx);
        self.drive_jump(cx);
        self.drive_way(cx);
        if let Ok(ca) = crate::switches::var("SEQUELIZER_DEV_TLS_CA") {
            self.take_files(Row::Ca, vec![PathBuf::from(ca)], cx);
        }
        self.drive_lake(cx);
        self.drive_store(cx);
        if connect {
            if self.reading.files == 0 {
                self.connect(cx);
            } else {
                self.reading.then_connect = true;
            }
        }
    }

    /// `SEQUELIZER_DEV_CONNECT=<tab>[,<menu>[:<name>]]`: that tab shown
    /// and that picker open, with `name` typed in Find or add. For
    /// screenshots, never in normal use.
    pub fn show(&mut self, tab: Tab, menu: Option<(Menu, &str)>, cx: &mut Context<Self>) {
        self.tab = tab;
        if let Some((menu, typed)) = menu {
            self.menu = Some(menu);
            self.env_query
                .update(cx, |field, cx| field.set_text(typed, cx));
        }
        cx.notify();
    }

    /// Puts the cursor in the shown tab's first field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// Listens for the keyboard moving to a field, to bring it into view:
    /// a form can be longer than its window.
    pub(super) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.watched.is_empty() {
            return;
        }
        let handles = self.fields.iter().chain([&self.url]);
        let handles: Vec<FocusHandle> = handles.map(|field| field.focus_handle(cx)).collect();
        self.watched = handles
            .iter()
            .map(|handle| {
                cx.on_focus(handle, window, |_, window, cx| {
                    // Heard while a frame is drawn, when none can be asked for.
                    cx.defer_in(window, Self::reveal);
                })
            })
            .collect();
    }

    /// Scrolls the field with the keyboard into view, no further than that.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut fields = self.fields.iter().chain([&self.url]);
        let focused = fields.find(|field| field.focus_handle(cx).is_focused(window));
        let Some(area) = focused.and_then(|field| field.read(cx).area()) else {
            return;
        };
        let view = self.scroll.bounds();
        // Its label over it, and its edge under it.
        let (above, below) = (px(AROUND), px(AROUND / 2.));
        let offset = self.scroll.offset();
        let by = if area.top() - above < view.top() {
            view.top() - area.top() + above
        } else if area.bottom() + below > view.bottom() {
            view.bottom() - area.bottom() - below
        } else {
            return;
        };
        self.scroll
            .set_offset(point(offset.x, (offset.y + by).min(px(0.))));
        cx.notify();
    }

    /// Anything typed makes the last result stale.
    pub(super) fn edited(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Idle | State::Connecting { .. }) {
            self.state = State::Idle;
        }
        self.take_token(cx);
        let files = self.files_at(cx);
        self.store.follow(&files);
        self.follow_defaults(cx);
        cx.notify();
    }

    /// What follows from the fields until the person decides otherwise:
    /// encryption off for a server on this Mac, verified elsewhere; the
    /// environment its names suggest; and the name it will be saved
    /// under, shown in the empty Name field.
    fn follow_defaults(&mut self, cx: &mut Context<Self>) {
        self.cloud_sql_follows(cx);
        let host: Box<str> = self.host.read(cx).text().trim().into();
        if !self.chosen.tls {
            self.tls = if guess::on_this_mac(&host) || self.via().encrypts() {
                TlsMode::Off
            } else {
                TlsMode::default()
            };
        }
        if !self.chosen.environment
            && let Some(guess) = self.environment_there(cx)
            && guess.id != self.environment.id
        {
            // The form's pick, kept apart from the list it came from.
            self.environment = guess.clone();
        }
        self.region_follows(cx);
        self.name_follows(cx);
    }

    /// The names connections have.
    fn names(&self) -> Vec<Box<str>> {
        // Copied: names are compared, not kept.
        self.databases.iter().map(|d| d.name.clone()).collect()
    }

    /// What it will be called, shown in the empty field for it.
    fn name_follows(&self, cx: &mut Context<Self>) {
        // One at an address of its own is named by it already.
        let host = if self.engine.takes_token() {
            ""
        } else {
            self.server(cx)
        };
        let placeholder = guess::new_name(self.called(cx), host, &self.names());
        self.name.update(cx, |field, cx| {
            field.set_placeholder(placeholder);
            cx.notify();
        });
    }

    /// The URL changed: read into the fields as far as it goes.
    fn url_typed(&mut self, cx: &mut Context<Self>) {
        // Copied: the fields below are updated while it is read.
        let text: Box<str> = self.url.read(cx).text().trim().into();
        self.url_problem = None;
        self.left_out = LeftOut::default();
        if text.is_empty() {
            return self.edited(cx);
        }
        // A file, or a lake's address, says so itself, whichever engine
        // was picked.
        if let Some((engine, path)) = file_address(&text).filter(|_| !self.is_edit()) {
            self.url.update(cx, |field, cx| field.set_text("", cx));
            self.pick_engine(engine, cx);
            self.file
                .path
                .update(cx, |field, cx| field.set_text(path, cx));
            self.take_token(cx);
            // The field it was typed in is gone.
            self.file.wants_keyboard = true;
            return self.edited(cx);
        }
        if let Some(pasted) = sequelizer_lake::read_address(&text) {
            if !self.is_edit() {
                self.engine = Engine::DuckLake;
            }
            if self.is_lake() {
                self.lake_pasted(pasted, cx);
                return self.edited(cx);
            }
        }
        match db::read_address(&text) {
            Ok(read) => match read.engine.filter(|engine| !self.takes(*engine)) {
                // An engine can't be changed under a saved connection.
                Some(other) if self.is_edit() => {
                    let (theirs, ours) = (other.display_name(), self.engine.display_name());
                    self.url_problem = Some(
                        format!(
                            "This is a {theirs} address, and this connection is to {ours}: make a new one for it."
                        )
                        .into(),
                    );
                }
                other => {
                    if let Some(other) = other {
                        self.pick_engine(other, cx);
                    }
                    self.fill_server(&read, cx);
                }
            },
            Err(error) => self.unreadable(&error),
        }
        self.edited(cx);
    }

    /// Whether an address of `other`'s goes with the engine picked.
    fn takes(&self, other: Engine) -> bool {
        self.engine == other
            // What lists a lake's tables.
            || (self.is_lake() && other == Engine::Postgres)
            // Signed in to alike, and the server says which of them it is.
            || (self.is_edit() && self.engine.is_mysql() && other.is_mysql())
    }

    /// The server is one of `engine`'s, whatever the address said: it says
    /// so from now on.
    fn connect_as(&mut self, engine: Engine, cx: &mut Context<Self>) {
        let url = pasted::bare(self.url.read(cx).text());
        let said = url
            .split_once("://")
            .map(|(_, rest)| format!("{}://{rest}", engine.url_scheme()));
        if let Some(url) = said {
            self.url.update(cx, |field, cx| field.set_text(&url, cx));
        }
        self.pick_engine(engine, cx);
    }

    /// The database typed; where none is, the one its engine always has.
    pub(super) fn database_or_usual<'a>(&self, cx: &'a App) -> &'a str {
        match self.database.read(cx).text().trim() {
            "" => self.engine.usual_database().unwrap_or_default(),
            typed => typed,
        }
    }

    /// Why what was pasted can't be read.
    pub(super) fn unreadable(&mut self, error: &db::Error) {
        self.url_problem = Some(format!("This can’t be read yet: {error}").into());
    }

    /// A server's address, each part in its field.
    pub(super) fn fill_server(&mut self, read: &ServerAddress, cx: &mut Context<Self>) {
        let fill = |field: &Entity<TextField>, value: &str, cx: &mut Context<Self>| {
            field.update(cx, |f, cx| f.set_text(value, cx));
        };
        fill(&self.host, read.host.as_deref().unwrap_or_default(), cx);
        fill(
            &self.port,
            &read.port.map_or_else(String::new, |port| port.to_string()),
            cx,
        );
        // PostgreSQL's own default: the database named after the login.
        let by_default = read
            .user
            .as_deref()
            .filter(|_| self.engine.is_named_after_login());
        let database = read.database.as_deref().or(by_default);
        self.left_out = LeftOut {
            database: database.is_none(),
            user: read.user.is_none(),
        };
        fill(&self.database, database.unwrap_or_default(), cx);
        fill(&self.user, read.user.as_deref().unwrap_or_default(), cx);
        if let Some(password) = &read.password {
            fill(&self.password, password, cx);
            self.cloud.by_password();
        }
        match read.tls {
            Some(tls) => {
                self.tls = tls;
                self.chosen.tls = true;
            }
            None => self.chosen.tls = false,
        }
    }

    /// The server's host, where there is one.
    pub(super) fn server<'a>(&'a self, cx: &'a App) -> &'a str {
        if self.engine.takes_token() {
            // Its names say which environment it is, as a host's do.
            self.file.text(cx)
        } else if self.is_file() {
            ""
        } else {
            self.host.read(cx).text().trim()
        }
    }

    /// Whether there is something to connect to: where, what and as whom.
    pub(super) fn filled(&self, cx: &App) -> bool {
        let server = self.is_file()
            || (!self.database_or_usual(cx).is_empty()
                && [&self.host, &self.user]
                    .into_iter()
                    .all(|field| !field.read(cx).text().trim().is_empty()));
        server
            && (!self.is_lake() || self.lake_filled(cx))
            && (!self.is_one_place() || !self.file.text(cx).is_empty())
    }

    /// What is still to be filled in: a button that can't be pressed says
    /// why. Not over an address still to be pasted, whose field says it.
    pub(super) fn wanting(&self, cx: &App) -> Option<Box<str>> {
        let begun = self.tab == Tab::Details
            || [&self.url, &self.host, &self.database, &self.user]
                .into_iter()
                .chain([&self.file.path, &self.lake.path])
                .any(|field| !field.read(cx).text().trim().is_empty());
        if !begun || self.url_problem.is_some() || self.filled(cx) {
            return None;
        }
        self.typed(cx).err()
    }

    /// The form as settings, or why it cannot be used yet.
    fn typed(&self, cx: &App) -> Result<Typed, Box<str>> {
        let text = |field: &Entity<TextField>| -> Box<str> { field.read(cx).text().trim().into() };
        let lake = if self.is_lake() {
            Some(self.lake.place(cx)?)
        } else {
            None
        };
        let file = self.file_target(cx)?;
        let keys = if self.engine.reads_stores() {
            let kept = self.editing.as_ref().and_then(|saved| saved.keys.as_ref());
            self.store.keys(kept, cx)?
        } else {
            None
        };
        let (host, database, user) = if self.is_file() {
            (Box::from(""), self.called(cx).into(), Box::from(""))
        } else {
            let database = self.database_or_usual(cx).into();
            (text(&self.host), database, text(&self.user))
        };
        let missing: Vec<&str> = [("host", &host), ("database", &database), ("user", &user)]
            .into_iter()
            .filter(|(_, value)| value.is_empty() && !self.is_file())
            .map(|(what, _)| what)
            .collect();
        if !missing.is_empty() {
            let missing = match missing.as_slice() {
                [most @ .., last] if !most.is_empty() => format!("{} and {last}", most.join(", ")),
                one => one.concat(),
            };
            return Err(format!("Fill in the {missing}.").into());
        }
        let port = if self.is_file() {
            0
        } else {
            guess::port(self.port.read(cx).text(), self.engine.default_port())?
        };
        let name: Box<str> = match &self.editing {
            // Its work stays where it is.
            Some(saved) => saved.name.clone(),
            None => guess::free_name(guess::default_name(&database, &host), &self.taken).into(),
        };
        let called = self.new_name(&database, &host, cx)?;
        if self.tls == TlsMode::Off
            && !self.is_file()
            && (self.ca.is_some() || self.client.is_some())
        {
            return Err(
                "Encryption is off, so the certificates chosen would go unused: pick Required or Verify the server, or remove them."
                    .into(),
            );
        }
        if let Some(why) = self.cloud_problem(&host) {
            return Err(why.into());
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
            engine: self.engine,
            name,
            called,
            host,
            port,
            database,
            user,
            tls: self.tls,
            // Typed owns what it saves; the form keeps its pick.
            environment: self.environment.clone(),
            ai_access,
            // Only straight to a lake's catalog, for now.
            way: if self.is_lake() || self.is_file() {
                None
            } else {
                self.way(cx)?
            },
            group: self.group,
            replica: self.replica && self.group.is_some(),
            password: self.password_source(cx),
            files: TlsFiles {
                // Typed owns what it saves; the form keeps showing them.
                ca: self.ca.clone(),
                client_cert: self.client.as_ref().map(|c| c.cert.clone()),
            },
            lake,
            file,
            keys,
        })
    }

    /// What a connection of its own is called: as typed, or after its
    /// database. One that joins another takes that one's name.
    fn new_name(&self, database: &str, host: &str, cx: &App) -> Result<Box<str>, Box<str>> {
        let typed = self.name.read(cx).text().trim();
        if typed.is_empty() || self.group.is_some() {
            return Ok(guess::new_name(database, host, &self.names()).into());
        }
        if self
            .databases
            .iter()
            .any(|d| d.name.eq_ignore_ascii_case(typed))
        {
            return Err(format!(
                "There’s already a connection called “{typed}”. Pick it under Connection to add this to it, or type another name."
            )
            .into());
        }
        Ok(typed.into())
    }

    /// Whether it is an environment of a connection with no other: made
    /// one of its own, it would be as it is.
    pub(super) fn is_alone(&self) -> bool {
        self.editing.as_ref().is_some_and(|saved| {
            let own = |d: &&Database| d.id == saved.group.id;
            self.databases.iter().find(own).is_some_and(|d| d.alone)
        })
    }

    /// The bastion, as filled in.
    pub(super) fn bastion(&self, cx: &App) -> Result<Route, Box<str>> {
        let host = self.bastion.read(cx).text().trim();
        if host.is_empty() {
            return Err(
                "Fill in the bastion’s host, or pick another way to reach the database.".into(),
            );
        }
        let port = guess::port(self.bastion_port.read(cx).text(), 22)?;
        let user = self.ssh_user.read(cx).text().trim();
        if user.is_empty() {
            return Err("Fill in the SSH user, under the bastion.".into());
        }
        let key = match &self.key {
            Key::Agent => SshKey::Agent,
            Key::File(path) => SshKey::File(path.clone()),
            Key::Kept { name, .. } => SshKey::Kept(name.clone()),
            Key::Password => SshKey::Password,
        };
        // A password is one bastion's own: only a key opens two.
        let jump = match key {
            SshKey::Password => None,
            _ => self.jump.typed(user, cx)?,
        };
        let route = Route::new(host, user).with_port(port).with_key(key);
        Ok(route.with_jump(jump))
    }

    /// What was typed, or is kept, is for another way of signing in.
    fn clear_ssh_secret(&self, cx: &mut Context<Self>) {
        self.ssh_passphrase.update(cx, |field, cx| {
            field.set_placeholder("");
            field.set_text("", cx);
        });
    }

    /// The bastion is signed in to with a password from now on.
    pub(super) fn ssh_by_password(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.key, Key::Password) {
            self.key = Key::Password;
            self.clear_ssh_secret(cx);
        }
        self.file_problem = None;
        self.edited(cx);
    }

    /// Whether it edits a saved connection, rather than making one.
    pub(super) const fn is_edit(&self) -> bool {
        self.editing.is_some()
    }

    /// The title over the form.
    pub(super) const fn title(&self) -> &'static str {
        match (&self.editing, self.first) {
            (Some(_), _) => "Edit connection",
            (None, true) => "Connect a database",
            (None, false) => "New connection",
        }
    }

    /// Turns an edit into a new connection with the same settings:
    /// Duplicate. The password and keys stay with the original; a copy
    /// asks for them.
    pub fn make_copy(&mut self, cx: &mut Context<Self>) {
        let Some(original) = self.editing.take() else {
            return;
        };
        self.name.update(cx, |f, cx| {
            let copy = format!("{} copy", original.group.name);
            f.set_text(&guess::free_name(copy, &self.names()), cx);
        });
        self.group = None;
        self.replica = false;
        for field in [
            &self.password,
            &self.ssh_passphrase,
            &self.through.password,
            &self.store.secret,
        ] {
            field.update(cx, |f, cx| {
                f.set_placeholder("");
                cx.notify();
            });
        }
        if let Key::Kept { .. } = self.key {
            self.key = Key::Agent;
        }
        // The client key stays with the original; the certificates are
        // copied with the rest once they are read.
        self.client = None;
        cx.notify();
    }

    /// A copy, made into another environment of `database`: where it is
    /// is asked again, the login and the rest stay, and it starts in environment `next` (the first the database
    /// has none in) until another is picked.
    pub fn make_environment(
        &mut self,
        next: Option<i64>,
        database: &Group,
        cx: &mut Context<Self>,
    ) {
        for field in [&self.name, &self.host, &self.url, &self.file.path] {
            field.update(cx, |f, cx| f.set_text("", cx));
        }
        if let Some(next) = next.and_then(|id| self.environments.iter().find(|e| e.id == id)) {
            // The form's pick, kept apart from the list it came from.
            self.environment = next.clone();
            self.chosen.environment = true;
        }
        self.group = Some(database.id);
        self.heading = Some(format!("Add an environment to {}", database.name).into());
        self.tab = Tab::Details;
        self.edited(cx);
    }

    /// `SEQUELIZER_DEV_CONNECT=add:<host>`: the host typed into the form
    /// Add environment opened. For screenshots, never in normal use.
    pub fn drive_host(&mut self, host: &str, cx: &mut Context<Self>) {
        self.host.update(cx, |field, cx| field.set_text(host, cx));
        self.edited(cx);
    }

    /// Opens the system's panel to choose the file (or files) for `row`.
    pub(super) fn choose(row: Row, cx: &Context<Self>) {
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
                let taken = read.and_then(|files| form.take(row, files, cx));
                if let Err(why) = taken {
                    form.file_problem = Some((row, why.into()));
                }
                form.edited(cx);
                form.read_one(cx);
            })
            .ok();
        });
        // Detached: it only fills the form, and does nothing once the
        // form is gone.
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
    fn take(
        &mut self,
        row: Row,
        files: Vec<KeptFile>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match row {
            Row::Ca => {
                let file = files.into_iter().next().ok_or("No file was chosen.")?;
                self.ca = Some(files::ca(file)?);
                // A CA file is for checking the server.
                self.tls = TlsMode::Verify;
                self.chosen.tls = true;
                self.certificates = true;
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
                self.certificates = true;
            }
            Row::Key => {
                let file = files.into_iter().next().ok_or("No file was chosen.")?;
                let text = std::str::from_utf8(&file.pem)
                    .map_err(|_| format!("{} isn't a key file (text).", file.name))?;
                let text = files::ssh_key(&file.name, text)?;
                if matches!(self.key, Key::Password) {
                    self.clear_ssh_secret(cx);
                }
                self.key = Key::Kept {
                    name: file.name,
                    text: Some(text),
                };
            }
        }
        Ok(())
    }

    /// Encryption, picked.
    pub(super) fn pick_tls(&mut self, tls: TlsMode, cx: &mut Context<Self>) {
        self.tls = tls;
        self.chosen.tls = true;
        self.edited(cx);
    }

    /// A file's Remove.
    pub(super) fn remove_file(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::Ca => self.ca = None,
            Row::Client => self.client = None,
            Row::Key => {
                if matches!(self.key, Key::Password) {
                    self.clear_ssh_secret(cx);
                }
                self.key = Key::Agent;
            }
        }
        self.file_problem = None;
        self.edited(cx);
    }

    /// A picker's button pressed: opens it, or closes it where it is open.
    pub(super) fn press_menu(
        &mut self,
        menu: Menu,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Outside the open list too, the same press has closed it already.
        let closed = self.pressed_out.take();
        let began = match event {
            ClickEvent::Mouse(click) => Some((menu, click.down.position)),
            _ => None,
        };
        if closed.is_none() || closed != began {
            self.toggle_menu(menu, window, cx);
        }
    }

    /// Pressed outside the open picker.
    pub(super) fn press_out(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.pressed_out = self.menu.map(|menu| (menu, at));
        self.close_menu(cx);
    }

    /// Opens or closes a picker under the fields.
    pub(super) fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        self.env_problem = None;
        if self.menu == Some(Menu::Environment) {
            self.env_query
                .update(cx, |field, cx| field.set_text("", cx));
            self.env_query.read(cx).focus_handle(cx).focus(window, cx);
        }
        if let Some(menu) = self.menu {
            self.ask_for(menu, cx);
        }
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// The environment, picked.
    pub(super) fn pick_environment(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(picked) = self.environments.iter().find(|e| e.id == id) {
            // The form's pick, kept apart from the list it came from.
            self.environment = picked.clone();
            self.chosen.environment = true;
        }
        self.menu = None;
        self.edited(cx);
    }

    /// What is typed in Find or add, and the environment of that very
    /// name, if there is one.
    pub(super) fn environment_typed<'a>(
        &'a self,
        cx: &'a App,
    ) -> (&'a str, Option<&'a Environment>) {
        let typed = self.env_query.read(cx).text().trim();
        let exact = self
            .environments
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(typed));
        (typed, exact)
    }

    /// Return in Find or add: the environment of that name, or a new one.
    fn environment_submitted(&mut self, cx: &mut Context<Self>) {
        let (typed, exact) = self.environment_typed(cx);
        match (typed.is_empty(), exact.map(|e| e.id)) {
            (true, _) => {}
            (false, Some(id)) => self.pick_environment(id, cx),
            (false, None) => self.add_environment(cx),
        }
    }

    /// The colour an environment being added gets: the one picked, or
    /// until then the first no environment has.
    pub(super) fn new_colour(&self) -> Hue {
        self.new_hue.unwrap_or_else(|| {
            let taken: Vec<Hue> = self.environments.iter().map(|e| e.hue).collect();
            Hue::free(&taken)
        })
    }

    /// Adds the environment typed, as careful as picked, and picks it.
    pub(super) fn add_environment(&self, cx: &Context<Self>) {
        // Owned: the name goes to the store's thread.
        let name: Box<str> = self.environment_typed(cx).0.into();
        let kind = self.new_kind;
        let hue = self.new_colour();
        let adding = cx.global::<Local>().ask(move |store| {
            let added = store.add_environment(&name, kind, hue)?;
            Ok::<_, sequelizer_store::Error>((added, store.environments()?))
        });
        cx.spawn(async move |form, cx| {
            let answer = adding.await;
            form.update(cx, |form, cx| {
                match answer {
                    Some(Ok((Ok(id), all))) => {
                        form.environments = all;
                        form.new_hue = None;
                        form.pick_environment(id, cx);
                        cx.emit(FormEvent::EnvironmentAdded);
                    }
                    Some(Ok((Err(problem), _))) => {
                        form.env_problem = Some(format!("It wasn’t added: {problem}.").into());
                    }
                    Some(Err(error)) => {
                        form.env_problem = Some(format!("It wasn’t added: {error}").into());
                    }
                    None => {
                        form.env_problem =
                            Some("Sequelizer’s own file isn’t available to add it to.".into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The database it is another environment of, picked; `None`: its own.
    pub(super) fn pick_database(&mut self, group: Option<i64>, cx: &mut Context<Self>) {
        self.group = group;
        if group.is_none() {
            self.replica = false;
        }
        self.menu = None;
        self.edited(cx);
    }

    /// Connects with what is typed; saved only once the server accepts it,
    /// and its secrets kept then. If it fails, taken again step by step
    /// in place, and nothing saved.
    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Connecting { .. }) {
            return;
        }
        let attempt = match self.attempt(cx) {
            Ok(attempt) => attempt,
            Err(why) => return self.invalid(why, cx),
        };
        let who = Who::of(&attempt.typed.target());
        let task = cx.spawn(async move |form, cx| attempt.run(form, cx).await);
        self.state = State::Connecting { who, _task: task };
        self.menu = None;
        cx.notify();
    }

    /// Test: every step of connecting, in place; nothing is saved.
    pub(super) fn test(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Connecting { .. }) {
            return;
        }
        match self.attempt(cx) {
            Ok(attempt) => {
                let (target, credentials) = (attempt.typed.target(), attempt.credentials());
                let check = cx.new(|cx| Check::start(target, credentials, cx));
                self.check(&check, true, cx);
            }
            Err(why) => self.invalid(why, cx),
        }
    }

    /// What Connect would try, as it is typed now.
    fn attempt(&self, cx: &App) -> Result<Attempt, Box<str>> {
        let typed = self.typed(cx)?;
        // Copied once to reach the IO thread; dropped after saving.
        let typed_in = |field: &Entity<TextField>| -> Option<Box<str>> {
            let text = field.read(cx).text();
            (!text.is_empty()).then(|| text.into())
        };
        Ok(Attempt {
            // The attempt's own copy: the form may be edited meanwhile.
            editing: self.editing.clone(),
            // One typed before a cloud was picked is nobody's.
            password: typed_in(&self.password).filter(|_| self.cloud().is_none()),
            passphrase: typed_in(self.way_secret()),
            key_file: match &self.key {
                Key::Kept {
                    text: Some(text), ..
                } => Some(text.clone()),
                _ => None,
            },
            tls_key: self.client.as_ref().and_then(|c| c.key.clone()),
            storage: self.store.typed_secret(cx).filter(|_| typed.keys.is_some()),
            keep_password: typed.password == PasswordFrom::System,
            typed,
        })
    }

    /// Step by step, in place: of a connect that failed, or for Test.
    fn check(&mut self, check: &Entity<Check>, test: bool, cx: &mut Context<Self>) {
        let is_edit = self.is_edit();
        check.update(cx, |check, _| check.set_in_form(is_edit));
        let events = cx.subscribe(check, |form, _, event: &CheckEvent, cx| {
            let test = matches!(form.state, State::Checked { test: true, .. });
            match event {
                CheckEvent::Trust(key) => {
                    // Copied into the job on the store's thread.
                    let key = key.clone();
                    // The store's jobs run in order: the next try reads it.
                    cx.global::<Local>().send(move |store| {
                        // A key that couldn't be stored is asked about again.
                        let done = store.trust_host_key(&key);
                        store.noted(done);
                    });
                }
                CheckEvent::Encrypt(tls) => form.pick_tls(*tls, cx),
                CheckEvent::LakeIn(schema) => form.lake_in(schema, cx),
                CheckEvent::As(engine) => form.connect_as(*engine, cx),
                CheckEvent::Database(name) => form
                    .database
                    .update(cx, |field, cx| field.set_text(name, cx)),
                CheckEvent::KeyFor(store) => {
                    // To be filled in first: nothing to try yet.
                    let field = form.store.ask_for_key(*store).focus_handle(cx);
                    form.wants_keyboard = Some(field);
                    return form.edited(cx);
                }
            }
            form.state = State::Idle;
            if test {
                form.test(cx);
            } else {
                form.connect(cx);
            }
        });
        let follow = cx.observe(check, |_, _, cx| {
            cx.notify();
        });
        self.state = State::Checked {
            // A handle is a cheap reference.
            check: check.clone(),
            test,
            _events: events,
            _follow: follow,
        };
        self.menu = None;
        cx.notify();
    }

    /// What stopped the last try, once its steps say.
    pub(super) fn problem(&self, cx: &App) -> Option<ConnectProblem> {
        match &self.state {
            State::Checked { check, .. } => check.read(cx).problem(),
            _ => None,
        }
    }

    fn invalid(&mut self, why: Box<str>, cx: &mut Context<Self>) {
        self.state = State::Invalid(why);
        cx.notify();
    }
}

/// Whether what is kept for the way there is still what it was kept as: a
/// key's passphrase, a bastion's password and a proxy's are each their own.
fn same_secret(before: Option<&Way>, now: Option<&Way>) -> bool {
    let what = |way: Option<&Way>| match way {
        Some(Way::Bastion(route)) if route.key == SshKey::Password => 1,
        Some(Way::Proxy(_)) => 2,
        _ => 0,
    };
    what(before) == what(now)
}

/// One press of Connect, owned for the task that carries it out.
struct Attempt {
    typed: Typed,
    editing: Option<SavedConnection>,
    /// Typed or chosen now; the rest come from where they are kept.
    password: Option<Box<str>>,
    passphrase: Option<Box<str>>,
    key_file: Option<Box<str>>,
    tls_key: Option<Box<str>>,
    storage: Option<Box<str>>,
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
            passphrase: given(&self.passphrase).unwrap_or(if self.keeps_ssh_secret() {
                kept.passphrase
            } else {
                Password::None
            }),
            key_file: given(&self.key_file).unwrap_or(kept.key_file),
            tls_key: given(&self.tls_key).unwrap_or(kept.tls_key),
            storage: given(&self.storage).unwrap_or(kept.storage),
        }
    }

    /// Whether what is kept for the bastion is still what it was kept as:
    /// a key's passphrase is never sent as a password, nor the other way.
    fn keeps_ssh_secret(&self) -> bool {
        let before = self.editing.as_ref().and_then(|saved| saved.way.as_ref());
        same_secret(before, self.typed.way.as_ref())
    }

    /// Connects; if it fails, the steps say where. Saved only once
    /// connected, with its certificates, and its secrets kept then.
    async fn run(self, form: WeakEntity<Form>, cx: &mut AsyncApp) {
        let ready = cx.update(|cx| windows::prepared(self.typed.target(), cx));
        let target = ready.await;
        // The target goes to the IO thread; its steps' words need it too.
        let opening = cx.update(|cx| {
            Connection::open_saying(cx.global::<Io>(), target.clone(), self.credentials())
        });
        let connection = match opening.await {
            Ok(connection) => connection,
            Err(stopped) => {
                form.update(cx, |form, cx| {
                    let check = cx.new(|_| Check::stopped(&target, stopped));
                    form.check(&check, false, cx);
                })
                // The form closed first.
                .ok();
                return;
            }
        };
        let stale = !self.keeps_ssh_secret() && self.passphrase.is_none();
        let Self {
            typed,
            editing,
            password,
            passphrase,
            key_file,
            tls_key,
            storage,
            keep_password,
        } = self;
        let id = editing.as_ref().map(|saved| saved.id);
        let new = id.is_none();
        // MySQL and MariaDB are signed in to alike: the server says which it is.
        let engine = connection.engine();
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
                    cx.notify();
                })
                .ok();
                return;
            }
        };
        if new {
            // Its window opens next: whether AI is on there is known first.
            cx.update(crate::ai_switch::read_again).await;
        }
        let keep = [
            (
                db::account_for(saved.id),
                password.filter(|_| keep_password),
            ),
            (db::passphrase_account_for(saved.id), passphrase),
            (db::key_file_account_for(saved.id), key_file),
            (db::tls_key_account_for(saved.id), tls_key),
            (db::storage_account_for(saved.id), storage),
        ];
        for (account, secret) in keep {
            let Some(secret) = secret else { continue };
            let keeping = cx.update(|cx| db::keep_secret(cx.global::<Io>(), account, secret));
            // Not kept: the window asks for it next time, and keeps it then.
            keeping.await.ok();
        }
        if !new {
            // An edit may leave secrets the connection no longer reads.
            let unused = db::unused_accounts(&saved, client_certificate)
                .into_iter()
                .chain(stale.then(|| db::passphrase_account_for(saved.id)))
                .collect();
            let forgetting = cx.update(|cx| db::forget_secrets(cx.global::<Io>(), unused));
            // Not forgotten: unread, and gone with the connection when it is.
            forgetting.await.ok();
        }
        form.update(cx, |form, cx| {
            form.state = State::Idle;
            cx.emit(FormEvent::Opened {
                saved: Box::new(saved),
                connection: Box::new(connection),
                new,
            });
            cx.notify();
        })
        .ok();
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use sequelizer_engine::Jump;

    use super::*;

    #[gpui::test]
    fn a_keys_passphrase_is_never_the_bastions_password(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        let typed = |form: &Form, cx: &App| form.ssh_passphrase.read(cx).text().to_owned();
        form.update(cx, |form, cx| {
            form.picked_via = Via::Bastion;
            form.key = Key::File("~/.ssh/id".into());
            form.ssh_passphrase
                .update(cx, |field, cx| field.set_text("of the key", cx));
            form.ssh_by_password(cx);
            assert_eq!(typed(form, cx), "");
            form.ssh_passphrase
                .update(cx, |field, cx| field.set_text("of the bastion", cx));
            // Pressed again, it stays.
            form.ssh_by_password(cx);
            assert_eq!(typed(form, cx), "of the bastion");
            form.remove_file(Row::Key, cx);
            assert_eq!(typed(form, cx), "");
        });
        let by = |key| Way::Bastion(Route::new("bastion", "sam").with_key(key));
        let (key, password) = (by(SshKey::Kept("id".into())), by(SshKey::Password));
        assert!(!same_secret(Some(&key), Some(&password)));
        assert!(!same_secret(Some(&password), Some(&key)));
        assert!(!same_secret(None, Some(&password)));
        assert!(same_secret(Some(&password), Some(&password)));
        let proxy = Way::from_key("socks\tproxy.corp\t1080\tana").unwrap();
        assert!(!same_secret(Some(&password), Some(&proxy)));
        assert!(same_secret(Some(&proxy), Some(&proxy)));
    }

    #[gpui::test]
    fn a_login_a_cloud_vouches_for_has_no_password(cx: &mut TestAppContext) {
        use sequelizer_engine::cloud::{Cloud, CloudLogin};

        let environments = vec![Environment::starting("staging").unwrap()];
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, environments, Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            let address = "postgres://ana:old@shop.abc.eu-west-1.rds.amazonaws.com/shop";
            form.url.update(cx, |url, cx| url.set_text(address, cx));
            form.url_typed(cx);
            // The address has a password, so that signs in until said.
            assert_eq!(form.cloud(), None);
            form.sign_in_by(Some(Cloud::Aws), cx);
            form.tls = TlsMode::Verify;
            form.chosen.tls = true;
            let attempt = form.attempt(cx).unwrap();
            assert!(attempt.password.is_none() && !attempt.keep_password);
            let login = CloudLogin::Aws {
                profile: "default".into(),
                region: None,
            };
            assert_eq!(attempt.typed.target().login.as_deref(), Some(&login));
            assert_eq!(attempt.typed.password, PasswordFrom::Cloud(login));
            // A password as good as this one is never sent in the clear.
            form.tls = TlsMode::Off;
            let why = form.attempt(cx).err().unwrap();
            assert!(why.contains("encrypted"), "{why}");
            // MariaDB has no such login at Google's.
            form.sign_in_by(Some(Cloud::Google), cx);
            assert_eq!(form.cloud(), Some(Cloud::Google));
            form.pick_engine(Engine::MariaDb, cx);
            assert_eq!(form.cloud(), None);
        });
    }

    #[gpui::test]
    fn a_first_bastion_is_reached_with_the_same_key_and_never_a_password(cx: &mut TestAppContext) {
        let first = Route::new("bastion", "sam").with_jump(Jump::from_key("sam@gate:22"));
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            form.picked_via = Via::Bastion;
            for (field, text) in [(&form.bastion, "bastion"), (&form.ssh_user, "sam")] {
                field.update(cx, |field, cx| field.set_text(text, cx));
            }
            form.jump = JumpFields::new(Some(&first), cx);
            assert_eq!(form.way(cx).unwrap(), Some(Way::Bastion(first)));
            form.ssh_by_password(cx);
            assert_eq!(form.bastion(cx).unwrap().jump, None);
        });
    }

    #[gpui::test]
    fn an_instance_of_googles_is_reached_by_its_proxy(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            let address = "postgres://ana@/shop?host=/cloudsql/shop-1:europe-west1:main";
            form.url.update(cx, |url, cx| url.set_text(address, cx));
            form.url_typed(cx);
            assert_eq!(form.via(), Via::CloudSql);
            assert_eq!(form.host.read(cx).text(), "shop-1:europe-west1:main");
            // Read again, as any press in the form does.
            form.url_typed(cx);
            assert_eq!(form.host.read(cx).text(), "shop-1:europe-west1:main");
            // The proxy encrypts it, and Google's login may go over it.
            assert_eq!(form.tls, TlsMode::Off);
            form.sign_in_by(Some(sequelizer_engine::cloud::Cloud::Google), cx);
            let typed = form.attempt(cx).unwrap().typed;
            assert_eq!(typed.way, Way::from_key("cloudsql\t"));
            // MariaDB isn't run there.
            form.pick_engine(Engine::MariaDb, cx);
            assert_eq!((form.via(), form.way(cx)), (Via::Direct, Ok(None)));
        });
    }

    #[gpui::test]
    fn a_clusters_name_says_which_environment_it_is(cx: &mut TestAppContext) {
        let environments = ["local", "staging", "production"]
            .iter()
            .filter_map(|name| Environment::starting(name))
            .zip(1..)
            .map(|(environment, id)| Environment { id, ..environment })
            .collect();
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, environments, Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            let address = "postgres://ana@shop-db.shop.svc.cluster.local/shop";
            form.url.update(cx, |url, cx| url.set_text(address, cx));
            form.url_typed(cx);
            // The domain every cluster has isn't this Mac.
            assert_eq!(&*form.environment.name, "staging");
            let way = Way::from_key("kubernetes\tprod-eu\t");
            form.through = ThroughFields::new(way.as_ref(), cx);
            form.go_via(Via::Kubernetes, cx);
            assert_eq!(&*form.environment.name, "production");
            assert_eq!(form.tls, TlsMode::Off);
        });
    }

    /// Past a bastion, `localhost` is the bastion's own, and a production
    /// there is never taken for this Mac's.
    #[gpui::test]
    fn a_bastions_localhost_is_not_this_macs(cx: &mut TestAppContext) {
        let environments = ["local", "staging", "production"]
            .iter()
            .filter_map(|name| Environment::starting(name))
            .zip(1..)
            .map(|(environment, id)| Environment { id, ..environment })
            .collect();
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, environments, Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            let address = "postgres://ana@localhost/shop";
            form.url.update(cx, |url, cx| url.set_text(address, cx));
            form.url_typed(cx);
            assert_eq!(&*form.environment.name, "local");
            form.go_via(Via::Bastion, cx);
            assert_eq!(&*form.environment.name, "staging");
            form.bastion
                .update(cx, |field, cx| field.set_text("gate.prod.example", cx));
            form.edited(cx);
            assert_eq!(&*form.environment.name, "production");
        });
    }

    #[gpui::test]
    fn a_proxys_password_is_never_the_bastions(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            form.ssh_passphrase
                .update(cx, |field, cx| field.set_text("of the key", cx));
            form.through
                .password
                .update(cx, |field, cx| field.set_text("of the proxy", cx));
            let typed = |form: &Form| form.way_secret().read(cx).text().to_owned();
            form.picked_via = Via::Bastion;
            assert_eq!(typed(form), "of the key");
            form.picked_via = Via::Proxy;
            assert_eq!(typed(form), "of the proxy");
            assert!(form.way(cx).unwrap_err().contains("proxy’s host"));
        });
    }

    /// The forms' fields were squeezed to the window's height, so nothing
    /// scrolled and what was below it could never be filled in.
    #[gpui::test]
    fn every_field_can_be_reached_in_a_low_window(cx: &mut TestAppContext) {
        use gpui::{ScrollDelta, ScrollEvent, size};

        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        cx.simulate_resize(size(px(900.), px(420.)));
        for (engine, tab) in Engine::ALL
            .into_iter()
            .flat_map(|engine| [(engine, Tab::Url), (engine, Tab::Details)])
        {
            form.update(cx, |form, cx| {
                form.pick_engine(engine, cx);
                form.tab = tab;
                form.url
                    .update(cx, |url, cx| url.set_text("postgres://db.example", cx));
                form.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
            cx.run_until_parked();
            let (view, longest) = form.read_with(cx, |form, _| {
                (form.scroll.bounds(), form.scroll.max_offset())
            });
            let last = |cx: &mut gpui::VisualTestContext| {
                cx.debug_bounds("fields-end").expect("the end").bottom()
            };
            let hidden = last(cx) - view.bottom();
            assert!(hidden > px(0.), "{engine:?} {tab:?} fits, so says nothing");
            assert_eq!(longest.y, hidden, "{engine:?} {tab:?}");
            cx.simulate_event(ScrollEvent {
                position: view.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-5_000.))),
                ..ScrollEvent::default()
            });
            cx.run_until_parked();
            assert_eq!(last(cx), view.bottom(), "{engine:?} {tab:?}");
        }
    }

    #[gpui::test]
    fn the_field_with_the_keyboard_is_in_view(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        cx.simulate_resize(gpui::size(px(900.), px(420.)));
        form.update(cx, |form, cx| {
            form.tab = Tab::Details;
            form.picked_via = Via::Bastion;
            cx.notify();
        });
        // Only a window in front says where its keyboard is.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        for pick in [
            (|form: &Form| form.ssh_user.clone()) as fn(&Form) -> Entity<TextField>,
            |form| form.host.clone(),
        ] {
            let field = form.read_with(cx, |form, _| pick(form));
            cx.update(|window, cx| field.focus_handle(cx).focus(window, cx));
            cx.run_until_parked();
            let area = field.read_with(cx, |field, _| field.area()).unwrap();
            let view = form.read_with(cx, |form, _| form.scroll.bounds());
            assert!(
                area.top() >= view.top() && area.bottom() <= view.bottom(),
                "{area:?} in {view:?}"
            );
        }
    }

    /// What the address leaves out is asked for under it, and a button
    /// that can't be pressed says what it waits for.
    /// A connection has a name; its environments only say which they are.
    #[gpui::test]
    fn a_new_connection_is_named_and_one_joined_is_not(cx: &mut TestAppContext) {
        let form = cx.update(|cx| {
            let environments = ["development", "staging"]
                .into_iter()
                .filter_map(Environment::starting)
                .collect();
            let saved = Database {
                id: 7,
                name: "shop".into(),
                alone: true,
                detail: "staging".into(),
            };
            cx.new(|cx| Form::new(None, environments, vec![saved], false, cx))
        });
        form.update(cx, |form, cx| {
            form.drive("postgres://ada:x@10.0.0.4/shop", false, cx);
            let called = |form: &Form, cx: &App| form.attempt(cx).map(|a| a.typed.called);
            // Another has that name: told apart without asking.
            assert_eq!(called(form, cx).as_deref(), Ok("shop on 10.0.0.4"));
            form.name.update(cx, |field, cx| field.set_text("Shop", cx));
            assert!(
                called(form, cx)
                    .unwrap_err()
                    .contains("already a connection")
            );
            // Part of that one: what was typed isn't asked about.
            form.pick_database(Some(7), cx);
            let typed = form.attempt(cx).map(|a| a.typed).ok().unwrap();
            assert_eq!(typed.group, Some(7));
            form.pick_database(None, cx);
            form.name
                .update(cx, |field, cx| field.set_text("Prism", cx));
            assert_eq!(called(form, cx).as_deref(), Ok("Prism"));
        });
    }

    #[gpui::test]
    fn what_an_address_leaves_out_is_asked_for_beside_it(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            assert_eq!(form.wanting(cx), None, "nothing typed yet");
            form.url
                .update(cx, |url, cx| url.set_text("postgres://db.example/shop", cx));
            form.url_typed(cx);
            let user = LeftOut {
                database: false,
                user: true,
            };
            assert_eq!(form.left_out, user);
            assert_eq!(form.wanting(cx).as_deref(), Some("Fill in the user."));
            form.user.update(cx, |user, cx| user.set_text("ada", cx));
            assert_eq!(form.wanting(cx), None);
            assert_eq!(form.left_out, user, "it stays where it is typed");
        });
    }

    #[gpui::test]
    fn a_pickers_button_closes_what_it_opened(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update_in(cx, |form, window, cx| {
            let at = |x: f32| point(px(x), px(5.));
            let click = |x: f32| {
                let down = gpui::MouseDownEvent {
                    position: at(x),
                    ..Default::default()
                };
                let up = gpui::MouseUpEvent::default();
                ClickEvent::Mouse(gpui::MouseClickEvent { down, up })
            };
            form.press_menu(Menu::Database, &click(1.), window, cx);
            assert_eq!(form.menu, Some(Menu::Database));
            // One press is both: outside the list, and on its button.
            form.press_out(at(1.), cx);
            form.press_menu(Menu::Database, &click(1.), window, cx);
            assert_eq!(form.menu, None);
            // Closed from elsewhere, it opens again at once.
            form.press_menu(Menu::Database, &click(1.), window, cx);
            form.press_out(at(9.), cx);
            form.press_menu(Menu::Database, &click(1.), window, cx);
            assert_eq!(form.menu, Some(Menu::Database));
        });
    }

    /// Nobody has to know what a database is called to see a server's.
    #[gpui::test]
    fn a_form_says_what_it_waits_for_and_opens_the_usual_database(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            form.tab = Tab::Details;
            let wanting = |form: &Form, cx: &App| form.wanting(cx);
            assert_eq!(
                wanting(form, cx).as_deref(),
                Some("Fill in the host and user.")
            );
            form.host.update(cx, |f, cx| f.set_text("db.example", cx));
            form.user.update(cx, |f, cx| f.set_text("ada", cx));
            assert_eq!(wanting(form, cx), None);
            assert_eq!(&*form.typed(cx).ok().unwrap().database, "postgres");
            // MySQL has none that everyone may open.
            form.pick_engine(Engine::MySql, cx);
            assert_eq!(wanting(form, cx).as_deref(), Some("Fill in the database."));
        });
    }

    #[gpui::test]
    fn what_a_terminal_is_told_fills_the_form(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            for (pasted, engine, database) in [
                ("psql -h db.example -U ada shop", Engine::Postgres, "shop"),
                ("mysql -h db.example -u ada -p shop", Engine::MySql, "shop"),
                (
                    "export DATABASE_URL=\"postgresql://ada@db.example/mysql?schema=public\"",
                    Engine::Postgres,
                    "mysql",
                ),
            ] {
                form.url.update(cx, |url, cx| url.set_text(pasted, cx));
                form.url_typed(cx);
                assert_eq!(form.url_problem, None, "{pasted}");
                let typed = form.typed(cx).ok().unwrap();
                assert_eq!((typed.engine, &*typed.database), (engine, database));
                assert_eq!((&*typed.host, &*typed.user), ("db.example", "ada"));
            }
            // The server was another kind: so is the address from now on.
            form.connect_as(Engine::MariaDb, cx);
            form.url_typed(cx);
            assert_eq!(form.engine, Engine::MariaDb);
            assert_eq!(&*form.typed(cx).ok().unwrap().database, "mysql");
        });
    }

    /// The whole statement pasted, the schema its lake is in with it.
    #[gpui::test]
    fn a_pasted_lake_keeps_its_schema(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            let schema = |form: &Form, cx: &App| {
                form.typed(cx).ok().and_then(|typed| {
                    match typed.lake.expect("a lake").place.catalog {
                        sequelizer_engine::lake::LakeCatalog::Postgres { schema } => schema,
                        _ => None,
                    }
                })
            };
            let statement = "ATTACH 'ducklake:postgres:host=127.0.0.1 dbname=flights user=ada' \
                             AS lake (METADATA_SCHEMA 'lake_catalog')";
            form.url.update(cx, |url, cx| url.set_text(statement, cx));
            form.url_typed(cx);
            assert_eq!(schema(form, cx).as_deref(), Some("lake_catalog"));
            form.lake_in("another", cx);
            assert_eq!(schema(form, cx).as_deref(), Some("another"));
        });
    }

    #[gpui::test]
    fn an_address_says_which_engine_it_is(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        for (address, engine, parts) in [
            (
                "mysql://ada:pw@db.example:3307/shop",
                Engine::MySql,
                ["db.example", "3307", "shop", "ada"],
            ),
            // No port or database said: nothing is made up for it.
            (
                "mariadb://ada@db.example",
                Engine::MariaDb,
                ["db.example", "", "", "ada"],
            ),
            // One that doesn't say goes with the engine picked.
            (
                "ada@db.example/shop",
                Engine::MariaDb,
                ["db.example", "", "shop", "ada"],
            ),
            // PostgreSQL's database is the login's own by default.
            (
                "postgres://ada@db.example",
                Engine::Postgres,
                ["db.example", "5432", "ada", "ada"],
            ),
        ] {
            form.update(cx, |form, cx| {
                form.url.update(cx, |url, cx| url.set_text(address, cx));
                form.url_typed(cx);
            });
            cx.run_until_parked();
            form.read_with(cx, |form, cx| {
                assert!(form.url_problem.is_none(), "{address}");
                assert_eq!(form.engine, engine, "{address}");
                let fields = [&form.host, &form.port, &form.database, &form.user];
                for (field, part) in fields.into_iter().zip(parts) {
                    assert_eq!(field.read(cx).text(), part, "{address}");
                }
            });
        }
    }

    /// What lists a lake's tables is a PostgreSQL of its own.
    #[gpui::test]
    fn a_lakes_postgres_stays_the_lakes(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            form.pick_engine(Engine::DuckLake, cx);
            form.url
                .update(cx, |url, cx| url.set_text("postgres://ada@db/lake", cx));
            form.url_typed(cx);
        });
        cx.run_until_parked();
        form.read_with(cx, |form, _| assert_eq!(form.engine, Engine::DuckLake));
    }
}
