//! Connecting, step by step, drawn in place under the form: reaching the
//! server, encrypting, signing in, reading what is inside. A connection
//! that failed is taken again one step at a time to say where it stopped
//! and why; Test does the same without saving anything. Steps arrive from
//! the IO thread as they finish.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, EventEmitter, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::cloud::Cloud;
use sequelizer_engine::storage::ObjectStore;
use sequelizer_engine::way::{Helper, Way};
use sequelizer_engine::{Checked, ConnectProblem, Engine, HostKey, Level, Step, TlsMode, address};
use sequelizer_pg::Tls;

use super::guess::explain;
use crate::assets::Icon;
use crate::db::{self, Credentials, Stopped, Target};
use crate::io::Io;
use crate::theme::size::{RADIUS, S1, S2, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon};
use crate::units;
use crate::windows;

/// What the check asks of the form holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckEvent {
    /// Trust this key of a bastion's, then try again.
    Trust(HostKey),
    /// Encrypt so instead, then try again.
    Encrypt(TlsMode),
    /// The lake is in this schema of the catalog's: try again there.
    LakeIn(Box<str>),
    /// The files are in this store, and no key was given: ask for one.
    KeyFor(ObjectStore),
    /// It is this kind of server: connect to it as one.
    As(Engine),
    /// The one named isn't there: open this, which nearly always is.
    Database(&'static str),
}

/// The store that turned `problem`'s read down for want of a key, as the
/// address in `message` says.
fn store_wanting(problem: ConnectProblem, has_key: bool, message: &str) -> Option<ObjectStore> {
    if problem != ConnectProblem::FilesRefused || has_key {
        return None;
    }
    message
        .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"'))
        .filter(|word| word.contains("://"))
        .find_map(ObjectStore::of)
}

/// The next setting to try where encryption stopped it: the gentlest that
/// can help, never one that can't. `None`: nothing to press would.
const fn encrypt_instead(problem: ConnectProblem, tls: Tls, may_turn_off: bool) -> Option<TlsMode> {
    match (problem, tls) {
        (ConnectProblem::Tls, Tls::VerifyFull) | (ConnectProblem::TlsWanted, Tls::Off) => {
            Some(TlsMode::Require)
        }
        (ConnectProblem::VerifyFirst, _) => Some(TlsMode::Verify),
        (ConnectProblem::NoTls, _) | (ConnectProblem::Tls, Tls::Require) if may_turn_off => {
            Some(TlsMode::Off)
        }
        _ => None,
    }
}

/// What a check is shown under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    /// A saved connection's card: nothing there changes it.
    Card,
    /// The form of one that is saved.
    Edit,
    /// The form of a new one.
    New,
}

/// How the check ended, once it has.
#[derive(Debug)]
enum Outcome {
    /// Every step passed: the server's version, and how long it all took.
    Passed { version: Box<str>, took: Duration },
    Failed {
        problem: ConnectProblem,
        message: Box<str>,
        /// The bastion's key, when it is one Sequelizer hasn't met.
        host_key: Option<HostKey>,
        /// The schemas that hold a lake, where the one looked in doesn't.
        lakes: Box<[Box<str>]>,
    },
}

impl Outcome {
    fn of(error: &db::Error) -> Self {
        Self::Failed {
            problem: error.connect_problem(),
            message: error.to_string().into(),
            host_key: error.unknown_host_key().cloned(),
            // The box keeps its own to show.
            lakes: error.lakes_found().into(),
        }
    }
}

/// Who connects where, for the steps' words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    pub host: Box<str>,
    pub port: u16,
    pub user: Box<str>,
    /// What the connection goes through, if anything.
    pub way: Option<Way>,
    /// For a lake: its catalog, and the store its files are in.
    pub lake: Option<(Box<str>, Box<str>)>,
    /// The file, for a database that is one, or its own address.
    pub file: Option<Box<str>>,
    /// The cloud that vouches for the login.
    pub cloud: Option<Cloud>,
    pub engine: Engine,
}

impl Who {
    pub fn of(target: &Target) -> Self {
        // Copied: the target goes to the IO thread.
        Self {
            host: target.host.clone(),
            port: target.port,
            user: target.user.clone(),
            way: target.way.clone(),
            lake: target.lake.as_ref().map(|lake| {
                let place = &lake.place;
                let catalog = place.catalog.path().map_or_else(
                    || format!("the catalog on {}:{}", target.host, target.port),
                    |path| format!("the catalog in {path}"),
                );
                let files = target.keys.as_ref().map_or_else(
                    || "its files".to_owned(),
                    |keys| format!("its files on {}", keys.described()),
                );
                (catalog.into(), files.into())
            }),
            file: target.file.as_ref().map(|file| file.path.clone()),
            cloud: target.login.as_ref().map(|login| login.cloud()),
            engine: target.engine(),
        }
    }

    /// The stages connecting there takes.
    fn stages(&self) -> impl Iterator<Item = Stage> + use<> {
        let there: &[Stage] = if self.file.is_some() {
            &[Stage::File]
        } else if self.lake.is_some() {
            &[Stage::Catalog, Stage::Files]
        } else {
            &[Stage::Reach, Stage::Encrypt, Stage::SignIn, Stage::Inside]
        };
        let login = self.cloud.map(|_| Stage::Login);
        let way = self.way.as_ref().map(|way| match way {
            Way::Bastion(_) => Stage::Bastion,
            Way::Proxy(_) | Way::Helper(_) => Stage::Through,
        });
        login.into_iter().chain(way).chain(there.iter().copied())
    }

    fn bastion(&self) -> &str {
        let route = self.way.as_ref().and_then(Way::bastion);
        route.map_or("", |route| &route.host)
    }

    /// What the way itself encrypts, where the database doesn't.
    fn encrypted_by(&self) -> Option<&'static str> {
        match self.way.as_ref()?.helper()? {
            helper @ (Helper::Kubernetes { .. } | Helper::CloudSql { .. }) => {
                Some(helper.program())
            }
            Helper::Ssm { .. } => None,
        }
    }

    fn cloud_name(&self) -> &'static str {
        self.cloud.map_or("", Cloud::display_name)
    }

    fn of_lake(&self) -> (&str, &str) {
        self.lake
            .as_ref()
            .map_or(("", ""), |(catalog, files)| (catalog, files))
    }

    /// The server's address, or its socket.
    fn server(&self) -> String {
        address::place(self.engine, &self.host, self.port)
    }

    /// What is being connected to, in a line.
    fn place(&self) -> String {
        match (&self.file, &self.lake) {
            (Some(file), _) => format!("Opening {file}"),
            (None, Some((catalog, _))) => format!("Opening {catalog}"),
            (None, None) => format!("Connecting to {} as {}", self.server(), self.user),
        }
    }
}

/// How a line stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Done,
    /// Done, with something worth knowing: TLS off.
    Note,
    Failed,
    Now,
    Waiting,
}

/// One line of the box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub took: Option<Duration>,
    pub mark: Mark,
}

/// The stages the box shows, each one or more of the driver's steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// A cloud's, before anything is reached.
    Login,
    Bastion,
    /// A proxy, or a program that opens a port.
    Through,
    Reach,
    Encrypt,
    SignIn,
    Inside,
    /// A lake's.
    Catalog,
    Files,
    /// A database's own.
    File,
}

impl Stage {
    const fn steps(self, through: bool) -> &'static [Step] {
        match (self, through) {
            (Self::Login, _) => &[Step::Login],
            (Self::Bastion, _) => &[Step::Dns, Step::Ssh],
            (Self::Through, _) => &[Step::Dns, Step::Through],
            (Self::Reach, true) => &[Step::Tcp],
            (Self::Reach, false) => &[Step::Dns, Step::Tcp],
            (Self::Encrypt, _) => &[Step::Tls],
            (Self::Catalog | Self::File, _) => &[Step::Catalog],
            (Self::Files, _) => &[Step::Files],
            (Self::SignIn, _) => &[Step::SignIn],
            (Self::Inside, _) => &[
                Step::Version,
                Step::Privileges,
                Step::Extensions,
                Step::Clock,
            ],
        }
    }

    /// The words while it is happening, or waiting to.
    fn doing(self, who: &Who) -> String {
        match self {
            Self::Login => format!("Getting a login from {}", who.cloud_name()),
            Self::Bastion => format!("Signing in to the bastion {}", who.bastion()),
            Self::Through => match &who.way {
                Some(Way::Proxy(proxy)) => format!("Reaching the proxy {}", proxy.host),
                Some(Way::Helper(helper)) => format!("Starting {}", helper.program()),
                Some(Way::Bastion(_)) | None => String::new(),
            },
            Self::Reach => format!("Reaching {}", who.server()),
            Self::Encrypt => "Encrypting".to_owned(),
            Self::SignIn => format!("Signing in as {}", who.user),
            Self::Inside => "Reading what’s inside".to_owned(),
            Self::File => format!("Opening {}", who.file.as_deref().unwrap_or_default()),
            Self::Catalog => format!("Opening {}", who.of_lake().0),
            Self::Files => format!("Reaching {}", who.of_lake().1),
        }
    }

    /// The words once it is done; `found` is what its last step found.
    fn done(self, who: &Who, found: &Checked) -> String {
        match self {
            Self::Login => format!("Got a login from {}", who.cloud_name()),
            Self::Bastion => format!("Signed in to the bastion {}", who.bastion()),
            Self::Through => match &who.way {
                Some(Way::Proxy(proxy)) => format!("Reached the proxy {}", proxy.host),
                Some(Way::Helper(helper)) => format!("Started {}", helper.program()),
                Some(Way::Bastion(_)) | None => String::new(),
            },
            Self::Reach => format!("Reached {}", who.server()),
            Self::Encrypt if address::is_socket(&who.host) => {
                "Nothing to encrypt: a socket stays on its machine".to_owned()
            }
            Self::Encrypt if found.level == Level::Note => who.encrypted_by().map_or_else(
                || "Not encrypted: TLS is off".to_owned(),
                |program| format!("Encrypted on the way by {program}"),
            ),
            Self::Encrypt if found.detail.is_empty() => "Encrypted".to_owned(),
            Self::Encrypt => format!("Encrypted with {}", found.detail),
            Self::SignIn => format!("Signed in as {}", who.user),
            Self::Inside => "Read what’s inside".to_owned(),
            Self::File => format!("Opened {}", who.file.as_deref().unwrap_or_default()),
            Self::Catalog => format!("Opened {}", who.of_lake().0),
            Self::Files => format!("Reached {}", who.of_lake().1),
        }
    }
}

/// How many lines the box has, so it keeps its height from the first.
pub fn line_count(who: &Who) -> usize {
    who.stages().count()
}

/// The box's lines from the steps taken so far. `failed`: the headline of
/// what stopped it, once it has; `ended`: no step is still to come.
pub fn lines(who: &Who, steps: &[Checked], failed: Option<&str>, ended: bool) -> Vec<Line> {
    let through = who.way.is_some();
    let mut current_given = false;
    who.stages()
        .map(|stage| {
            let of = stage.steps(through);
            let taken = || steps.iter().filter(|c| of.contains(&c.step));
            // None where it wasn't measured by itself.
            let took = taken()
                .map(|c| c.took)
                .reduce(|a, b| a + b)
                .filter(|took| !took.is_zero());
            let stopped_here = taken().any(|c| c.level == Level::Failed);
            let last = of
                .last()
                .and_then(|last| steps.iter().find(|c| c.step == *last));
            // A step that passed, and (when it ended well) the stages whose
            // later steps the driver had no reason to take.
            let passed = last.filter(|_| !stopped_here);
            let (text, mark) = match passed {
                Some(found) => {
                    let mark = if found.level == Level::Note {
                        Mark::Note
                    } else {
                        Mark::Done
                    };
                    (stage.done(who, found), mark)
                }
                None if !current_given => {
                    current_given = true;
                    match failed {
                        Some(headline) => (
                            format!("{}: {}", stage.doing(who), lower_first(headline)),
                            Mark::Failed,
                        ),
                        None if ended => (stage.doing(who), Mark::Waiting),
                        None => (stage.doing(who), Mark::Now),
                    }
                }
                None => (stage.doing(who), Mark::Waiting),
            };
            Line { text, took, mark }
        })
        .collect()
}

/// A headline as the end of a sentence: "The password…" → "the password…".
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

pub struct Check {
    who: Who,
    steps: Vec<Checked>,
    outcome: Option<Outcome>,
    tls: Tls,
    /// A key for the store of its files was given.
    has_key: bool,
    /// Encryption may be turned off: no cloud's login needs it, and no
    /// certificate was chosen for it.
    may_turn_off: bool,
    /// The database to open instead of one that isn't there.
    usual: Option<&'static str>,
    /// Where it is, which says what of it can be pressed.
    under: Under,
    /// Kept so the check is not dropped; dropping it would stop it.
    _task: Task<()>,
}

impl EventEmitter<CheckEvent> for Check {}

impl std::fmt::Debug for Check {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Check")
            .field("steps", &self.steps.len())
            .finish_non_exhaustive()
    }
}

impl Check {
    /// Starts checking at once. Nothing is stored, whatever the password.
    pub fn start(target: Target, credentials: Credentials, cx: &Context<Self>) -> Self {
        let check = Self::of(&target);
        let ready = windows::prepared(target, cx);
        let task = cx.spawn(async move |check, cx| {
            let target = ready.await;
            let (mut steps, testing) =
                cx.update(|cx| db::test(cx.global::<Io>(), target, credentials));
            while let Some(step) = steps.recv().await {
                let shown = check.update(cx, |check, cx| {
                    check.steps.push(step);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let outcome = match testing.await {
                Ok(tested) => Outcome::Passed {
                    version: tested.version.to_string().into(),
                    took: tested.took,
                },
                Err(error) => Outcome::of(&error),
            };
            check
                .update(cx, |check, cx| {
                    check.outcome = Some(outcome);
                    cx.notify();
                })
                .ok();
        });
        Self {
            _task: task,
            ..check
        }
    }

    /// The steps of a connection to `target` that `stopped`: nothing is
    /// tried again.
    pub fn stopped(target: &Target, stopped: Stopped) -> Self {
        let Stopped { mut steps, error } = stopped;
        let problem = error.connect_problem();
        // A lake opens in one go: its files come after its catalog.
        let is_files = matches!(
            problem,
            ConnectProblem::FilesRefused | ConnectProblem::FilesUnreachable
        );
        if is_files && steps.is_empty() {
            steps.push(Checked {
                step: Step::Catalog,
                level: Level::Ok,
                detail: Box::default(),
                error: None,
                took: Duration::ZERO,
            });
        }
        Self {
            steps,
            outcome: Some(Outcome::of(&error)),
            ..Self::of(target)
        }
    }

    /// One to `target`, before anything of it is known.
    fn of(target: &Target) -> Self {
        let files = &target.tls_files;
        Self {
            who: Who::of(target),
            steps: Vec::new(),
            outcome: None,
            tls: target.tls,
            has_key: target.keys.is_some(),
            may_turn_off: target.login.is_none()
                && files.ca.is_none()
                && files.client_cert.is_none(),
            usual: target
                .engine()
                .usual_database()
                .filter(|usual| *usual != &*target.database),
            under: Under::Card,
            _task: Task::ready(()),
        }
    }

    /// Under a form, which can change what it says to.
    pub const fn set_in_form(&mut self, is_edit: bool) {
        self.under = if is_edit { Under::Edit } else { Under::New };
    }

    /// What stopped it, once it has stopped.
    pub const fn problem(&self) -> Option<ConnectProblem> {
        match &self.outcome {
            Some(Outcome::Failed { problem, .. }) => Some(*problem),
            _ => None,
        }
    }

    /// Whether it is still taking steps.
    pub const fn running(&self) -> bool {
        self.outcome.is_none()
    }

    /// The bastion's key, unknown here, and Trust this key and try again.
    fn trust(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let Some(Outcome::Failed {
            problem: problem @ (ConnectProblem::SshHostUnknown | ConnectProblem::SshHostChanged),
            host_key: Some(key),
            ..
        }) = &self.outcome
        else {
            return None;
        };
        let label = if *problem == ConnectProblem::SshHostChanged {
            "Trust the new key and try again"
        } else {
            "Trust this key and try again"
        };
        // The last bastion is named above; one on the way to it isn't.
        let named = self.who.way.as_ref().and_then(Way::bastion);
        let on_the_way = named.is_none_or(|r| (&r.host, r.port) != (&key.host, key.port));
        let whose =
            on_the_way.then(|| format!("This is the first bastion, {}:{}.", key.host, key.port));
        // Copied into the event: the box keeps its own to show.
        let trusted = key.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(S2))
                .children(whose)
                .child(
                    div()
                        .mono()
                        .child(SharedString::from(key.fingerprint.to_string())),
                )
                .child(
                    Button::new("trust", label)
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(CheckEvent::Trust(trusted.clone()));
                        })),
                ),
        )
    }
}

impl Check {
    /// The store that wants a key, where none was given.
    fn wants_key(&self) -> Option<ObjectStore> {
        match &self.outcome {
            Some(Outcome::Failed {
                problem, message, ..
            }) => store_wanting(*problem, self.has_key, message),
            _ => None,
        }
    }

    /// Whether what would get past it is a press away here: trying the
    /// same again isn't what to do then.
    pub fn has_instead(&self) -> bool {
        self.under != Under::Card
            && match &self.outcome {
                Some(Outcome::Failed {
                    problem,
                    lakes,
                    host_key,
                    ..
                }) => {
                    !lakes.is_empty()
                        || host_key.is_some()
                        || self.wants_key().is_some()
                        || (matches!(problem, ConnectProblem::OtherServer(Some(_)))
                            // A saved connection stays its engine's.
                            && self.under == Under::New)
                        || self.another_database().is_some()
                        || self.encrypt_instead().is_some()
                }
                _ => false,
            }
    }

    /// A database whose address says whether it is encrypted has no setting
    /// of its own to change.
    fn encrypt_instead(&self) -> Option<TlsMode> {
        let problem = self.problem().filter(|_| !self.who.engine.takes_token())?;
        encrypt_instead(problem, self.tls, self.may_turn_off)
    }

    fn another_database(&self) -> Option<&'static str> {
        self.usual
            .filter(|_| self.problem() == Some(ConnectProblem::NoSuchDatabase))
    }

    /// The one change that would get past what stopped it, to press here
    /// rather than to look for in the form.
    fn instead(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let Some(Outcome::Failed { problem, lakes, .. }) = &self.outcome else {
            return None;
        };
        if !self.has_instead() {
            return None;
        }
        let column = div().flex().flex_col().items_start().gap(px(S2)).pt(px(S1));
        if !lakes.is_empty() {
            // A database seldom has more than one or two.
            let lakes = lakes.iter().take(LAKES).enumerate().map(|(at, schema)| {
                // Copied into the event: the box keeps its own to show.
                let picked = schema.clone();
                Button::new(("lake-in", at), format!("Open the one in {schema}"))
                    .kind(Kind::Primary)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(CheckEvent::LakeIn(picked.clone()));
                    }))
            });
            return Some(column.children(lakes));
        }
        if let Some(store) = self.wants_key() {
            let label = format!("Fill in a key for {}", store.display_name());
            let button = Button::new("key-for", label)
                .kind(Kind::Primary)
                .small()
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(CheckEvent::KeyFor(store))));
            return Some(column.child(button));
        }
        if let ConnectProblem::OtherServer(Some(engine)) = *problem {
            let label = format!("Connect to it as {}", engine.display_name());
            let button = Button::new("connect-as", label)
                .kind(Kind::Primary)
                .small()
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(CheckEvent::As(engine))));
            return Some(column.child(button));
        }
        if let Some(usual) = self.another_database() {
            let button = Button::new("usual-database", format!("Open {usual} instead"))
                .kind(Kind::Primary)
                .small()
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(CheckEvent::Database(usual))));
            let means = "Nearly every server has it, and the others are listed there.";
            return Some(
                column
                    .child(div().text_color(rgb(palette.muted)).child(means))
                    .child(button),
            );
        }
        let tls = self.encrypt_instead()?;
        let (label, means) = match tls {
            TlsMode::Off => (
                "Connect without encryption",
                "What you read and write can then be seen on the way: only for your own Mac, or a network you trust.",
            ),
            TlsMode::Require => (
                if self.tls == Tls::Off {
                    "Encrypt it"
                } else {
                    "Encrypt without verifying"
                },
                "Nobody on the way can read it, but nothing proves the server is the one you mean.",
            ),
            TlsMode::Verify => (
                "Verify the server",
                "Its certificate is checked before the password goes.",
            ),
        };
        Some(
            column
                .child(div().text_color(rgb(palette.muted)).child(means))
                .child(
                    Button::new("encrypt-instead", label)
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(CheckEvent::Encrypt(tls));
                        })),
                ),
        )
    }
}

/// As many schemas as are offered at once.
const LAKES: usize = 4;

impl Render for Check {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let wants_key = self.wants_key().is_some();
        let explained = |problem| {
            if wants_key {
                let headline = "the store wants a key".to_owned();
                return (
                    headline,
                    "What is there isn’t open to everyone, and no key was given.",
                );
            }
            explain(problem, self.who.engine)
        };
        let headline = self.problem().map(|problem| explained(problem).0);
        let rows = lines(
            &self.who,
            &self.steps,
            headline.as_deref(),
            self.outcome.is_some(),
        );
        let after: Option<AnyElement> = match &self.outcome {
            None => None,
            Some(Outcome::Passed { version, took }) => Some(
                div()
                    .text_color(rgb(palette.ok))
                    .child(format!(
                        "It connects: {version}, in {}. Nothing was saved.",
                        units::duration(*took)
                    ))
                    .into_any_element(),
            ),
            Some(Outcome::Failed {
                problem,
                message,
                host_key,
                lakes,
            }) => {
                let says_more = match problem {
                    ConnectProblem::NoFile
                    | ConnectProblem::OtherServer(_)
                    | ConnectProblem::VerifyFirst => false,
                    // Where the address decides, it says how to write it.
                    ConnectProblem::NoTls => self.who.engine.takes_token(),
                    // The key is shown under it, to be trusted.
                    ConnectProblem::SshHostUnknown | ConnectProblem::SshHostChanged => {
                        host_key.is_none()
                    }
                    // A status alone, already said in words.
                    ConnectProblem::PasswordNeeded | ConnectProblem::PasswordRefused => {
                        !self.who.engine.takes_token()
                    }
                    _ => true,
                };
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        // Found elsewhere, the message says where.
                        .children(lakes.is_empty().then(|| explained(*problem).1))
                        // The server's own words, where they say more.
                        .children(says_more.then(|| {
                            div()
                                .when(lakes.is_empty(), |d| {
                                    d.mono().text_color(rgb(palette.muted))
                                })
                                .child(SharedString::from(message.to_string()))
                        }))
                        .children(self.trust(palette, cx))
                        .children(self.instead(palette, cx))
                        .into_any_element(),
                )
            }
        };
        frame(palette, &self.who)
            .children(rows.iter().map(|line| row(line, palette)))
            .children(after.map(|after| div().pt(px(S1)).pl(px(S6)).child(after)))
    }
}

/// The box while the connection itself is being made: one line, in the
/// room the steps would take.
pub fn connecting(who: &Who, palette: &Palette) -> Div {
    let line = Line {
        text: who.place(),
        took: None,
        mark: Mark::Now,
    };
    frame(palette, who).child(row(&line, palette))
}

/// The row's height, and the space between rows.
const ROW: f32 = 16.;
const BETWEEN: f32 = 6.;

fn frame(palette: &Palette, who: &Who) -> Div {
    // As many lines as the steps will take, so nothing below moves as
    // they come in. A handful of lines: the cast is exact.
    #[expect(
        clippy::cast_precision_loss,
        reason = "four or five lines, exact in an f32"
    )]
    let count = line_count(who) as f32;
    div()
        .min_h(px(count * ROW + (count - 1.) * BETWEEN + 20.))
        .flex()
        .flex_col()
        .gap(px(BETWEEN))
        .px(px(S4))
        .py(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .small()
}

fn row(line: &Line, palette: &Palette) -> Div {
    let disc = |fill: u32, which: Icon| {
        div()
            .size(px(ROW))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(rgb(fill))
            .child(icon(which, 10., palette.on_accent))
    };
    let ring = |color: u32, width: f32| {
        div()
            .size(px(ROW))
            .flex_none()
            .rounded_full()
            .border(px(width))
            .border_color(rgb(color))
            .bg(rgb(palette.work))
    };
    let mark = match line.mark {
        Mark::Done => disc(palette.ok, Icon::Check),
        Mark::Note => disc(palette.warning, Icon::Check),
        Mark::Failed => disc(palette.danger, Icon::Close),
        Mark::Now => ring(palette.accent, 2.),
        Mark::Waiting => ring(palette.strong, 1.5),
    };
    let ink = match line.mark {
        Mark::Waiting => palette.muted,
        Mark::Failed => palette.danger,
        Mark::Done | Mark::Note | Mark::Now => palette.work_text,
    };
    div()
        .flex()
        .items_start()
        .gap(px(S2))
        .text_color(rgb(ink))
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(SharedString::from(line.text.clone())),
        )
        .children(line.took.map(|took| {
            div()
                .flex_none()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(units::duration(took))
        }))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sequelizer_engine::{Checked, Engine, Level, Route, Step};

    use super::{
        Cloud, ConnectProblem, Mark, ObjectStore, Tls, TlsMode, Way, Who, encrypt_instead,
        line_count, lines, store_wanting,
    };

    #[test]
    fn a_store_that_wants_a_key_is_named_by_what_it_turned_down() {
        let said = "HTTP GET error reading 's3://lake/shop/a.parquet' (HTTP 403 Forbidden)";
        let refused = ConnectProblem::FilesRefused;
        assert_eq!(store_wanting(refused, false, said), Some(ObjectStore::S3));
        // One was given: it is that one that is wrong.
        assert_eq!(store_wanting(refused, true, said), None);
        assert_eq!(store_wanting(refused, false, "HTTP 403"), None);
        let gone = ConnectProblem::FilesUnreachable;
        assert_eq!(store_wanting(gone, false, said), None);
    }

    #[test]
    fn what_encryption_stopped_offers_one_step_that_can_help() {
        use ConnectProblem::{NoTls, PasswordRefused, Tls as Failed, TlsWanted, VerifyFirst};
        for (problem, tls, may_turn_off, offered) in [
            // A certificate nobody vouches for: still encrypted.
            (Failed, Tls::VerifyFull, true, Some(TlsMode::Require)),
            (Failed, Tls::Require, true, Some(TlsMode::Off)),
            // Encrypting without a check can't help where there is none.
            (NoTls, Tls::VerifyFull, true, Some(TlsMode::Off)),
            (NoTls, Tls::VerifyFull, false, None),
            (Failed, Tls::Require, false, None),
            (TlsWanted, Tls::Off, true, Some(TlsMode::Require)),
            (VerifyFirst, Tls::Off, true, Some(TlsMode::Verify)),
            (PasswordRefused, Tls::VerifyFull, true, None),
        ] {
            assert_eq!(encrypt_instead(problem, tls, may_turn_off), offered);
        }
    }

    fn who(bastion: bool) -> Who {
        Who {
            host: "db.staging.internal".into(),
            port: 5432,
            user: "app_user".into(),
            way: bastion.then(|| Way::Bastion(Route::new("bastion.example.com", "sam"))),
            lake: None,
            file: None,
            cloud: None,
            engine: Engine::Postgres,
        }
    }

    fn step(step: Step, level: Level, detail: &str) -> Checked {
        Checked {
            step,
            level,
            detail: detail.into(),
            error: None,
            took: Duration::from_millis(9),
        }
    }

    #[test]
    fn a_clouds_login_comes_before_the_server_is_reached() {
        let who = Who {
            cloud: Some(Cloud::Azure),
            ..who(false)
        };
        let shown = lines(&who, &[], Some("No login was given"), true);
        assert_eq!(shown.len(), line_count(&who));
        assert_eq!(
            shown[0].text,
            "Getting a login from Azure: no login was given"
        );
        assert_eq!(
            (shown[0].mark, shown[1].mark),
            (Mark::Failed, Mark::Waiting)
        );
        let got = [step(Step::Login, Level::Ok, "")];
        let shown = lines(&who, &got, None, false);
        assert_eq!(shown[0].text, "Got a login from Azure");
        assert_eq!((shown[0].mark, shown[1].mark), (Mark::Done, Mark::Now));
    }

    #[test]
    fn steps_read_as_the_board_writes_them_while_it_signs_in() {
        let taken = [
            step(Step::Dns, Level::Ok, "10.0.0.4"),
            step(Step::Tcp, Level::Ok, ""),
            step(Step::Tls, Level::Ok, "TLSv1.3"),
        ];
        let shown = lines(&who(false), &taken, None, false);
        let said: Vec<(&str, Mark)> = shown.iter().map(|l| (l.text.as_str(), l.mark)).collect();
        assert_eq!(
            said,
            [
                ("Reached db.staging.internal:5432", Mark::Done),
                ("Encrypted with TLSv1.3", Mark::Done),
                ("Signing in as app_user", Mark::Now),
                ("Reading what’s inside", Mark::Waiting),
            ]
        );
        // DNS and TCP are one line: their times add up.
        assert_eq!(shown[0].took, Some(Duration::from_millis(18)));
        assert_eq!(shown[2].took, None);
    }

    #[test]
    fn a_password_turned_down_stops_at_signing_in() {
        let taken = [
            step(Step::Dns, Level::Ok, ""),
            step(Step::Tcp, Level::Ok, ""),
            step(Step::Tls, Level::Note, "off"),
            step(Step::SignIn, Level::Failed, ""),
        ];
        let shown = lines(
            &who(false),
            &taken,
            Some("The password was turned down"),
            true,
        );
        assert_eq!(shown[1].text, "Not encrypted: TLS is off");
        assert_eq!(shown[1].mark, Mark::Note);
        assert_eq!(
            shown[2].text,
            "Signing in as app_user: the password was turned down"
        );
        assert_eq!(shown[2].mark, Mark::Failed);
        assert_eq!(shown[3].mark, Mark::Waiting);
    }

    #[test]
    fn a_host_never_found_fails_on_the_first_line_with_no_step_passed() {
        let taken = [step(Step::Dns, Level::Failed, "")];
        let shown = lines(
            &who(false),
            &taken,
            Some("The host name wasn’t found"),
            true,
        );
        assert_eq!(shown[0].mark, Mark::Failed);
        assert!(shown[1..].iter().all(|l| l.mark == Mark::Waiting));
    }

    #[test]
    fn through_a_bastion_there_is_a_line_for_it_first() {
        let taken = [
            step(Step::Dns, Level::Ok, ""),
            step(Step::Ssh, Level::Ok, ""),
        ];
        let shown = lines(&who(true), &taken, None, false);
        assert_eq!(shown.len(), 5);
        assert_eq!(
            shown[0].text,
            "Signed in to the bastion bastion.example.com"
        );
        assert_eq!(shown[1].mark, Mark::Now);
    }

    #[test]
    fn a_program_that_opens_the_way_is_started_first() {
        let who = Who {
            way: Way::from_key("kubernetes\t\t"),
            ..who(false)
        };
        let taken = [
            step(Step::Through, Level::Ok, "kubectl"),
            step(Step::Tcp, Level::Ok, ""),
            step(Step::Tls, Level::Note, "off"),
        ];
        let shown = lines(&who, &taken, None, false);
        let said: Vec<&str> = shown.iter().take(3).map(|l| l.text.as_str()).collect();
        assert_eq!(
            said,
            [
                "Started kubectl",
                "Reached db.staging.internal:5432",
                "Encrypted on the way by kubectl"
            ]
        );
        let shown = lines(&who, &[], Some("kubectl isn’t on this Mac"), true);
        assert_eq!(shown[0].text, "Starting kubectl: kubectl isn’t on this Mac");
    }

    #[test]
    fn a_check_that_passed_has_every_line_done() {
        let taken = [
            Step::Dns,
            Step::Tcp,
            Step::Tls,
            Step::SignIn,
            Step::Version,
            Step::Privileges,
            Step::Extensions,
            Step::Clock,
        ]
        .map(|s| step(s, Level::Ok, ""));
        let shown = lines(&who(false), &taken, None, true);
        assert!(shown.iter().all(|l| l.mark == Mark::Done), "{shown:?}");
        assert_eq!(shown[3].text, "Read what’s inside");
    }
}
