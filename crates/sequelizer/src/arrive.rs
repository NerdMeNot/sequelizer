//! Home's one box, from the Arriving boards (R1, R2, R4, R5): a URL,
//! key=value or an address typed or pasted, read into its parts as it is
//! typed, the password asked in place, and Connect. Nothing is looked for
//! on this Mac. A connection is saved only once the server accepts it; one
//! that fails is checked step by step in place, to say where it stopped,
//! and nothing is saved. A name that looks like production is confirmed
//! by typing the database's name before connecting.

use gpui::{
    AnyElement, App, AppContext as _, AsyncApp, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription,
    Task, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, Engine, Protection, TlsMode};
use sequelizer_store::{ConnectionSettings, Environment, Joining, PasswordFrom, SavedConnection};

use crate::checks::{TestRequest, TestScreen};
use crate::db::{self, Connection, Credentials, Password, Target};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, dot, segmented};

/// What the box asks of Home.
pub enum ArriveEvent {
    /// More options: the full form, with what was typed.
    More(Box<str>),
    /// Connected and saved: open it in a window of its own.
    Opened {
        saved: Box<SavedConnection>,
        connection: Box<Connection>,
    },
}

/// What was typed, read into its parts.
struct Read {
    host: Box<str>,
    port: u16,
    user: Option<Box<str>>,
    database: Option<Box<str>>,
    tls: TlsMode,
    /// Written into the URL; used, and kept only if the person keeps it.
    password: Option<Box<str>>,
}

impl Read {
    /// The database: as typed, else PostgreSQL's own default, the login's
    /// name.
    fn database(&self) -> Option<&str> {
        self.database.as_deref().or(self.user.as_deref())
    }
}

enum State {
    Idle,
    /// Kept so the attempt is not dropped; dropping it would stop it.
    Connecting {
        _task: Task<()>,
    },
    /// It failed: the step-by-step check, in place.
    Failed(Entity<TestScreen>),
    /// Saving it failed after connecting: why.
    NotSaved(SharedString),
}

pub struct Arrive {
    appearance: Appearance,
    address: Entity<TextField>,
    password: Entity<TextField>,
    /// The database's name, typed to connect to production.
    confirm: Entity<TextField>,
    keep: PasswordFrom,
    read: Option<Result<Read, SharedString>>,
    /// The person's environments, in pipeline order.
    environments: Vec<Environment>,
    /// "Not production" pressed: the guess is set aside.
    not_protected: bool,
    /// Home has databases saved (R8): the box is a strip over them, for
    /// another one.
    another: bool,
    state: State,
    _fields: Vec<Subscription>,
}

impl EventEmitter<ArriveEvent> for Arrive {}

/// The keyboard's place: the box.
impl Focusable for Arrive {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.address.read(cx).focus_handle(cx)
    }
}

impl Arrive {
    pub fn new(
        appearance: Appearance,
        environments: Vec<Environment>,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |text: &'static str, secret: bool, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let field = TextField::new("", cx).with_placeholder(text);
                let mut field = if secret { field.secret() } else { field.mono() };
                field.set_appearance(appearance, cx);
                field
            })
        };
        let address = field("Paste a postgres:// URL, or type a host", false, cx);
        let password = field("Password", true, cx);
        let confirm = field("", false, cx);
        let fields = [&address, &password, &confirm]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |arrive, _, event: &FieldEvent, cx| match event {
                    FieldEvent::Changed => arrive.edited(cx),
                    FieldEvent::Submit => arrive.connect(cx),
                })
            })
            .collect();
        Self {
            appearance,
            address,
            password,
            confirm,
            keep: PasswordFrom::System,
            read: None,
            environments,
            not_protected: false,
            another: false,
            state: State::Idle,
            _fields: fields,
        }
    }

    pub fn set_environments(&mut self, environments: Vec<Environment>, cx: &mut Context<Self>) {
        self.environments = environments;
        cx.notify();
    }

    pub fn set_look(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        for field in [&self.address, &self.password, &self.confirm] {
            field.update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        if let State::Failed(check) = &self.state {
            check.update(cx, |check, cx| check.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_OPEN` for the box: types `text`, and with
    /// `connect` presses Connect. For development, never in normal use.
    pub fn drive(&mut self, text: &str, connect: bool, cx: &mut Context<Self>) {
        self.address
            .update(cx, |field, cx| field.set_text(text, cx));
        self.edited(cx);
        if connect {
            self.connect(cx);
        }
    }

    /// The box changed: read it again; a failed attempt is set aside.
    fn edited(&mut self, cx: &mut Context<Self>) {
        let text = self.address.read(cx).text();
        let read = if text.trim().is_empty() {
            None
        } else {
            Some(
                db::read_address(Engine::Postgres, text)
                    .map(|url| {
                        let host = url.host.unwrap_or_default();
                        let tls = url.tls.unwrap_or_else(|| {
                            if on_this_mac(&host) {
                                TlsMode::Off
                            } else {
                                TlsMode::Verify
                            }
                        });
                        Read {
                            port: url.port.unwrap_or_else(|| Engine::Postgres.default_port()),
                            user: url.user,
                            database: url.database,
                            tls,
                            password: url.password,
                            host,
                        }
                    })
                    .map_err(|error| error.to_string().into()),
            )
        };
        let host_changed = match (&self.read, &read) {
            (Some(Ok(old)), Some(Ok(new))) => old.host != new.host,
            _ => true,
        };
        if host_changed {
            self.not_protected = false;
        }
        self.read = read;
        if matches!(self.state, State::Failed(_) | State::NotSaved(_)) {
            self.state = State::Idle;
        }
        cx.notify();
    }

    /// The environment it will be saved in: guessed from its names, the
    /// person's first of that kind; else the first shared one.
    fn environment(&self) -> Option<&Environment> {
        let Some(Ok(read)) = &self.read else {
            return None;
        };
        guess_environment(
            &self.environments,
            &read.host,
            read.database().unwrap_or_default(),
            self.not_protected,
        )
    }

    /// Why Connect can't be pressed yet, if it can't.
    fn blocked(&self, cx: &App) -> Option<&'static str> {
        let read = match &self.read {
            None => return Some("Type or paste where the database is."),
            Some(Err(_)) => return Some("Fix what is typed first."),
            Some(Ok(read)) => read,
        };
        if read.user.is_none() {
            return Some("Add the login: sam@host, or a URL with a user.");
        }
        if matches!(self.state, State::Connecting { .. }) {
            return Some("Connecting…");
        }
        let Some(environment) = self.environment() else {
            return Some("Sequelizer's own file isn't read yet, so there is nowhere to save it.");
        };
        let protected = environment.is_protected();
        let typed = self.confirm.read(cx).text().trim();
        (protected && Some(typed) != read.database())
            .then_some("Type the database's name to connect.")
    }

    /// Connects with what is typed; saved only once the server accepts it.
    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.blocked(cx).is_some() {
            return;
        }
        let (Some(Ok(read)), Some(environment)) = (&self.read, self.environment()) else {
            return;
        };
        let (Some(user), Some(database)) = (read.user.as_deref(), read.database()) else {
            return;
        };
        let typed = self.password.read(cx).text();
        let password: Option<Box<str>> = if typed.is_empty() {
            // The URL's, if it had one; the box keeps its own.
            read.password.clone()
        } else {
            Some(typed.into())
        };
        let attempt = Attempt {
            // Owned: the target travels to the IO thread.
            target: Target {
                host: read.host.clone(),
                port: read.port,
                user: user.into(),
                database: database.into(),
                tls: read.tls.into(),
                route: None,
                trusted_hosts: Box::default(),
                tls_files: db::TlsCopies::default(),
            },
            protection: environment.protection,
            settings: Saving {
                name: database.into(),
                host: read.host.clone(),
                port: read.port,
                database: database.into(),
                user: user.into(),
                tls: read.tls,
                environment: environment.id,
                ai_access: AiAccess::default_for(environment.protection),
                password: self.keep,
            },
            keep: self.keep == PasswordFrom::System,
            password,
        };
        let task = cx.spawn(async move |arrive, cx| attempt.run(arrive, cx).await);
        self.state = State::Connecting { _task: task };
        cx.notify();
    }

    /// Whether Home has databases saved: the box then asks for another,
    /// with More options beside Connect (R8).
    pub fn set_another(&mut self, another: bool, cx: &mut Context<Self>) {
        if self.another == another {
            return;
        }
        self.another = another;
        let hint = if another {
            "Connect to another database: paste a postgres:// URL, or type a host"
        } else {
            "Paste a postgres:// URL, or type a host"
        };
        self.address.update(cx, |field, cx| {
            field.set_placeholder(hint);
            cx.notify();
        });
        cx.notify();
    }

    /// It failed: checked step by step, in place.
    fn failed(&mut self, request: TestRequest, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let check = cx.new(|cx| TestScreen::start(request, appearance, cx).compact());
        self.state = State::Failed(check);
        cx.notify();
    }

    /// Connected and saved: the box empties, and Home opens its window.
    fn arrived(&mut self, saved: SavedConnection, connection: Connection, cx: &mut Context<Self>) {
        self.state = State::Idle;
        self.read = None;
        for field in [&self.address, &self.password, &self.confirm] {
            field.update(cx, |field, cx| field.set_text("", cx));
        }
        cx.emit(ArriveEvent::Opened {
            saved: Box::new(saved),
            connection: Box::new(connection),
        });
        cx.notify();
    }

    fn more(&self, cx: &mut Context<Self>) {
        let text: Box<str> = self.address.read(cx).text().into();
        cx.emit(ArriveEvent::More(text));
    }
}

/// One press of Connect, owned for the task that carries it out.
struct Attempt {
    target: Target,
    protection: Protection,
    settings: Saving,
    /// Keep the password once accepted.
    keep: bool,
    password: Option<Box<str>>,
}

impl Attempt {
    fn credentials(&self) -> Credentials {
        // A copy for each connection made with it.
        Credentials::password(
            self.password
                .as_deref()
                .map_or(Password::None, |p| Password::Given(p.into())),
        )
    }

    /// Connects; if it fails, the step-by-step check says where. Saved
    /// only once connected, and the password kept then.
    async fn run(self, arrive: WeakEntity<Arrive>, cx: &mut AsyncApp) {
        // The target goes to the IO thread; the check may need it again.
        let target = self.target.clone();
        let opening =
            cx.update(|cx| Connection::open(cx.global::<Io>(), target, self.credentials()));
        let Ok(connection) = opening.await else {
            let request = TestRequest {
                credentials: self.credentials(),
                target: self.target,
                engine: Engine::Postgres,
                protection: self.protection,
                editing: false,
            };
            arrive
                .update(cx, |arrive, cx| arrive.failed(request, cx))
                .ok();
            return;
        };
        let settings = self.settings;
        let saving = cx.update(|cx| {
            cx.global::<Local>().ask(move |store| {
                let id = store.save_connection(None, &settings.settings())?;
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
                let why: SharedString = match failed {
                    Some(Err(error)) => {
                        format!("Connected, but it couldn't be saved: {error}").into()
                    }
                    _ => "Connected, but Sequelizer's own file isn't available to save it.".into(),
                };
                arrive
                    .update(cx, |arrive, cx| {
                        arrive.state = State::NotSaved(why);
                        cx.notify();
                    })
                    .ok();
                return;
            }
        };
        if let Some(password) = self.password.filter(|_| self.keep) {
            let keeping = cx.update(|cx| db::keep_password(cx.global::<Io>(), saved.id, password));
            // Not kept: the window asks for it next time, and keeps it then.
            keeping.await.ok();
        }
        arrive
            .update(cx, |arrive, cx| arrive.arrived(saved, connection, cx))
            .ok();
    }
}

/// What is saved once it connects, owned for the store's thread.
struct Saving {
    name: Box<str>,
    host: Box<str>,
    port: u16,
    database: Box<str>,
    user: Box<str>,
    tls: TlsMode,
    environment: i64,
    ai_access: AiAccess,
    password: PasswordFrom,
}

impl Saving {
    fn settings(&self) -> ConnectionSettings<'_> {
        ConnectionSettings {
            name: &self.name,
            engine: Engine::Postgres,
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
            tls: self.tls,
            environment: self.environment,
            ai_access: self.ai_access,
            route: None,
            joining: Joining::New(&self.database),
            replica: false,
            password: &self.password,
        }
    }
}

/// The environment a connection to `database` on `host` is put in: guessed
/// from its names, the person's first of that kind (the one its names
/// name, if any); else the first shared one. `not_protected`: the person
/// said it isn't production.
pub fn guess_environment<'a>(
    environments: &'a [Environment],
    host: &str,
    database: &str,
    not_protected: bool,
) -> Option<&'a Environment> {
    let guess = Protection::guess(host, database)
        .filter(|kind| !(not_protected && *kind == Protection::Protected));
    let first = |kind: Protection| environments.iter().find(|e| e.protection == kind);
    let named = |kind: Protection| {
        environments
            .iter()
            .filter(|e| e.protection == kind)
            .find(|e| names(host, database, &e.name))
    };
    guess
        .and_then(|kind| named(kind).or_else(|| first(kind)))
        .or_else(|| first(Protection::Shared))
        .or_else(|| environments.iter().find(|e| !e.is_protected()))
}

/// Whether the host or database names an environment, as teams shorten
/// them: `db-stg` is staging, `prd` production.
fn names(host: &str, database: &str, environment: &str) -> bool {
    const SHORT: [(&str, &str); 6] = [
        ("stg", "staging"),
        ("stage", "staging"),
        ("prod", "production"),
        ("prd", "production"),
        ("dev", "development"),
        ("test", "testing"),
    ];
    let environment = environment.to_ascii_lowercase();
    let (host, database) = (host.to_ascii_lowercase(), database.to_ascii_lowercase());
    host.split(|c: char| !c.is_ascii_alphanumeric())
        .chain(database.split(|c: char| !c.is_ascii_alphanumeric()))
        .any(|word| {
            word == environment
                || SHORT
                    .iter()
                    .any(|(short, long)| word == *short && environment == *long)
        })
}

fn on_this_mac(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

impl Render for Arrive {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let failed = matches!(self.state, State::Failed(_));
        let blocked = self.blocked(cx);
        let label = if failed { "Retry" } else { "Connect" };
        let field = div()
            .flex_1()
            .min_w_0()
            .rounded(px(RADIUS))
            .when(failed, |d| d.border_1().border_color(rgb(palette.danger)))
            // Entity handles are cheap references.
            .child(self.address.clone());
        let row = div()
            .flex()
            .gap(px(S2))
            .items_center()
            .child(field)
            .child(
                Button::new("arrive-connect", label)
                    .kind(Kind::Primary)
                    .disabled(blocked.is_some())
                    .render(palette)
                    .on_click(cx.listener(|arrive, _, _, cx| arrive.connect(cx))),
            )
            .when(self.another, |row| {
                row.child(
                    Button::new("arrive-more-strip", "More options")
                        .render(palette)
                        .on_click(cx.listener(|arrive, _, _, cx| arrive.more(cx))),
                )
            });
        let below: AnyElement = match (&self.read, &self.state) {
            (_, State::Failed(check)) => div()
                .flex()
                .flex_col()
                .gap(px(S2))
                // Entity handles are cheap references.
                .child(check.clone())
                .child(Self::more_line("Nothing was saved.", palette, cx))
                .into_any_element(),
            (_, State::NotSaved(why)) => note(palette.danger, why.clone()).into_any_element(),
            (None, _) if self.another => div().into_any_element(),
            (None, _) => Self::takes(palette, cx).into_any_element(),
            (Some(Err(why)), _) => div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(note(palette.danger, why.clone()))
                .child(Self::takes(palette, cx))
                .into_any_element(),
            (Some(Ok(read)), _) => self.read_as(read, palette, cx).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(row)
            .child(below)
            .children(
                matches!(self.state, State::Connecting { .. })
                    .then(|| note(palette.muted, "Connecting…")),
            )
    }
}

impl Arrive {
    /// R1: the forms it takes, and More options.
    fn takes(palette: &Palette, cx: &Context<Self>) -> Div {
        let form = |text: &'static str| {
            div()
                .px(px(S2))
                .py(px(2.))
                .rounded(px(RADIUS))
                .bg(rgb(palette.hover))
                .mono()
                .small()
                .text_color(rgb(palette.work_text))
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .small()
            .child(div().text_color(rgb(palette.muted)).child("Takes"))
            .child(form("postgres://user@host/db"))
            .child(form("host=… dbname=…"))
            .child(form("host:port"))
            .child(div().flex_1())
            .child(Self::more_button(palette, cx))
    }

    fn more_button(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        Button::new("arrive-more", "More options")
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            .on_click(cx.listener(|arrive, _, _, cx| arrive.more(cx)))
    }

    fn more_line(words: &'static str, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .child(Self::more_button(palette, cx))
            .child(div().flex_1())
            .child(note(palette.muted, words))
    }

    /// R2: what was read, the password in place, and where it is saved;
    /// R5 when that is a protected environment.
    fn read_as(&self, read: &Read, palette: &Palette, cx: &Context<Self>) -> Div {
        let part = |name: &'static str, value: SharedString| {
            div()
                .h(px(26.))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.hover))
                .small()
                .child(div().text_color(rgb(palette.muted)).child(name))
                .child(div().mono().child(value))
        };
        let tls = match read.tls {
            TlsMode::Off => "off",
            TlsMode::Require => "require",
            TlsMode::Verify => "verify full",
        };
        let chips = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Read as"),
            )
            .child(part("host", read.host.to_string().into()))
            .child(part("port", read.port.to_string().into()))
            .children(
                read.database()
                    .map(|d| part("database", d.to_owned().into())),
            )
            .children(
                read.user
                    .as_deref()
                    .map(|u| part("user", u.to_owned().into())),
            )
            .child(part("TLS", tls.into()));
        let parts = div()
            .flex()
            .items_start()
            .gap(px(S2))
            .child(chips)
            .child(Self::more_button(palette, cx));
        let password = read
            .password
            .is_none()
            .then(|| self.password_row(read, palette, cx));
        let card = div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .child(parts)
            .children(password);
        let environment = self.environment();
        let after: AnyElement = match environment {
            Some(env) if env.is_protected() => {
                self.production(read, env, palette, cx).into_any_element()
            }
            Some(env) => div()
                .small()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "Connect, then it is saved as {} · {}; you can rename it after.",
                    read.database().unwrap_or_default(),
                    env.name
                ))
                .into_any_element(),
            None => div().into_any_element(),
        };
        div().flex().flex_col().gap(px(S3)).child(card).child(after)
    }

    /// The password for the login, typed in place, and whether it is kept.
    fn password_row(&self, read: &Read, palette: &Palette, cx: &Context<Self>) -> Div {
        let user = read.user.as_deref().unwrap_or("the login");
        div()
            .flex()
            .items_end()
            .gap(px(S3))
            .child(
                div()
                    .w(px(300.))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .small()
                            .semibold()
                            .child(format!("Password for {user}")),
                    )
                    // Entity handles are cheap references.
                    .child(self.password.clone()),
            )
            .child(segmented(
                palette,
                "arrive-keep",
                [
                    (PasswordFrom::System, "Keep it in Sequelizer", None),
                    (PasswordFrom::Ask, "Ask each time", None),
                ],
                self.keep,
                cx,
                |arrive: &mut Self, keep, _, cx| {
                    arrive.keep = keep;
                    cx.notify();
                },
            ))
    }

    /// R5: a production guess, confirmed before connecting.
    fn production(
        &self,
        read: &Read,
        env: &Environment,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let database = read.database().unwrap_or_default().to_owned();
        let guard = |title: &'static str, words: &'static str| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(div().small().semibold().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(words))
        };
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.danger))
            .bg(rgb(palette.work))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child("This looks like")
                    .child(dot(palette.danger, 7.))
                    .child(div().semibold().child(format!("{} · protected", env.name)))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(format!("from the name {}", read.host)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .child(guard("Red everywhere", "Title bar, tabs, commits"))
                    .child(guard("Writes ask first", "Its name typed to commit"))
                    .child(guard("AI: suggest only", "Raised only in Settings")),
            )
            .child(
                div()
                    .w(px(300.))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().small().child(format!("Type {database} to connect")))
                    .child(self.confirm.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(note(palette.muted, "Asked once, when it is first saved."))
                    .child(div().flex_1())
                    .child(
                        Button::new("arrive-not-production", "Not production")
                            .kind(Kind::Secondary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|arrive, _, _, cx| {
                                arrive.not_protected = true;
                                cx.notify();
                            })),
                    ),
            )
    }
}

fn note(color: u32, words: impl Into<SharedString>) -> Div {
    div().small().text_color(rgb(color)).child(words.into())
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn a_host_names_the_environment_as_teams_shorten_it() {
        assert!(names("db-stg.internal", "orders", "staging"));
        assert!(names("db.internal", "orders_uat", "UAT"));
        assert!(names("prd-1.internal", "orders", "production"));
        assert!(!names("db-stg.internal", "orders", "development"));
        // Inside another word it isn't one: "product" is not "prod".
        assert!(!names("products.internal", "orders", "production"));
    }
}
