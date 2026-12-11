//! The Admin surface (the `A1 AdminHome` and `7a Activity` boards): the
//! server itself, in a tab of its own, tinted and titled "Admin" so a
//! screenshot says which surface it was. Admin actions never appear on a
//! Work screen; Work screens link here.
//!
//! Admin opens a connection of its own, so a query stuck in the person's
//! session never holds up the screen meant to unstick it, and an action
//! never lands inside their transaction. It signs in as the window's login
//! unless the person chose another for Admin (a DBA's login, with Work's
//! staying read-only): one saved for the same server, or one typed here and
//! kept in the Keychain. Each action shows its exact SQL first, asks for
//! the database's name on production, and goes to the audit log.
//!
//! A login without the rights an area needs still opens Admin: everything
//! here is read from statistics and the catalog. What it can't see shows
//! as hidden, what it can't do is replaced by the reason and the grant
//! that would allow it, and "This login's access" sets it all out.
//!
//! Sessions refresh every two seconds only while drawn: the loop ends
//! when the tab is hidden, paused or hovered, and the next frame drawn
//! starts it again. Nothing is read while the tab is closed or behind
//! another.

mod access;
mod confirm;
mod health;
mod home;
mod maintenance;
mod nav;
mod newrole;
mod roles;
mod server;
mod sessions;
mod signin;

use std::time::{Duration, Instant, SystemTime};

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{Access, Activity, Applies, Job, Setting, Signal, Upkeep};
use sequelizer_pg::admin::{idle_timeout_sql, signal_sql};
use sequelizer_pg::health::CREATE_STATEMENTS_SQL;
use sequelizer_pg::settings::setting_sql;

use crate::db::{Connection, Target};
use crate::field::TextField;
use crate::theme::Appearance;

pub(super) use signin::{Own, Place};

/// How often Sessions reads again while shown (and a running job's
/// progress, on Maintenance).
const EVERY: Duration = Duration::from_secs(2);

/// How often the overview reads again while shown.
const OVERVIEW_EVERY: Duration = Duration::from_secs(10);

/// How often Health reads again while shown.
const HEALTH_EVERY: Duration = Duration::from_secs(60);

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AdminEvent {
    /// Keep this action in the audit log.
    Audit { sql: Box<str>, outcome: Box<str> },
    /// Open this statement in a new query tab, to read or plan it: Admin
    /// never runs it.
    OpenSql(Box<str>),
    /// Another page is shown: what the assistant is told changes.
    Moved,
    /// A page's read came in: its counts, which the assistant is told.
    Read,
}

/// Admin's own connection.
enum Link {
    Opening {
        _task: Task<()>,
    },
    Open {
        connection: Box<Connection>,
        /// The login it signed in as.
        login: Box<str>,
        /// It is the window's own login.
        own: bool,
        way: Box<signin::Way>,
    },
    /// Admin has no password to sign in with: the person gives a login.
    SignIn,
    Failed(Box<str>),
}

/// Admin's pages, listed beside the rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Health,
    Sessions,
    Maintenance,
    Settings,
    Roles,
    Access,
}

impl Page {
    /// `SEQUELIZER_DEV_ADMIN`'s page: any other value is the overview.
    fn from_dev(value: Option<&str>) -> Self {
        match value {
            Some("health") => Self::Health,
            Some("sessions") => Self::Sessions,
            Some("maintenance") => Self::Maintenance,
            Some("settings") => Self::Settings,
            Some("roles" | "who" | "newrole" | "rls") => Self::Roles,
            Some("access") => Self::Access,
            _ => Self::Overview,
        }
    }
}

/// A read a page shows.
enum Got<T> {
    Nothing,
    Ready(Box<T>, SystemTime),
    Failed(Box<str>),
}

impl<T> Got<T> {
    const fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value, _) => Some(value),
            Self::Nothing | Self::Failed(_) => None,
        }
    }
}

/// The last read of the sessions.
enum Read {
    Nothing,
    Ready {
        activity: Box<Activity>,
        at: SystemTime,
    },
    Failed(Box<str>),
}

/// An Admin action, shown with its SQL before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Signal {
        pid: i32,
        signal: Signal,
    },
    /// End transactions left idle for `minutes`, in new sessions of `login`
    /// or, with `everyone`, of every login on the database.
    Timeout {
        login: Box<str>,
        everyone: bool,
        minutes: u32,
    },
    /// A maintenance job, run on a connection of its own.
    Job(Box<Job>),
    /// A server setting set (or, with `None`, back to its default) and
    /// the configuration reloaded.
    Setting {
        name: Box<str>,
        value: Option<Box<str>>,
    },
    /// Create the statement statistics in this database.
    CreateStatementStats,
    /// Create a role, as planned on New role.
    CreateRole(Box<sequelizer_pg::roles::RolePlan>),
}

impl Action {
    fn applies(login: &str, everyone: bool) -> Applies {
        if everyone {
            Applies::Database
        } else {
            Applies::Login(login.into())
        }
    }

    fn sql(&self, database: &str) -> String {
        match self {
            Self::Signal { pid, signal } => signal_sql(*signal, *pid),
            Self::Timeout {
                login,
                everyone,
                minutes,
            } => idle_timeout_sql(&Self::applies(login, *everyone), database, *minutes),
            Self::Job(job) => job.sql.to_string(),
            Self::Setting { name, value } => setting_sql(name, value.as_deref()),
            Self::CreateStatementStats => CREATE_STATEMENTS_SQL.to_owned(),
            Self::CreateRole(plan) => plan.shown(),
        }
    }
}

/// The confirmation open over the page.
struct Confirm {
    action: Action,
    /// On production: where the database's name is typed.
    typed: Option<Entity<TextField>>,
    _typed: Option<Subscription>,
    /// A setting's new value, typed.
    value: Option<Entity<TextField>>,
    _value: Option<Subscription>,
    focus: FocusHandle,
    state: Step,
}

/// Where a confirmed action is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Ready,
    Running,
    Failed(Box<str>),
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "the live loop's independent conditions, each set by its own event"
)]
pub(super) struct AdminView {
    appearance: Appearance,
    focus: FocusHandle,
    place: Place,
    page: Page,
    /// Its list of pages is shown beside the rail (⌘B hides it).
    list: bool,
    link: Link,
    access: Option<Access>,
    read: Read,
    upkeep: Got<Upkeep>,
    settings: Got<Vec<Setting>>,
    /// When the page that reads on its own clock (the overview, Health)
    /// last read.
    page_at: Option<Instant>,
    health: Got<sequelizer_engine::health::Health>,
    /// Health's span, and what it keeps on this Mac to measure it.
    span: health::Span,
    readings: health::Readings,
    /// Roles and access: its views, reads and the new role's form.
    roles: roles::RolesPage,
    /// The maintenance job running, if one is.
    running: Option<maintenance::Running>,
    /// What came of the last job when it wasn't plainly done (it failed,
    /// or left what it was for in place), until another starts.
    job_note: Option<maintenance::JobNote>,
    /// The job that just finished, to see in the next read whether it
    /// did what it was for.
    ran: Option<sequelizer_engine::admin::Work>,
    /// Which settings Server settings lists, and its filter.
    listing: server::Listing,
    /// A read under way.
    reading: Option<Task<()>>,
    /// The two-second loop, while it runs.
    live: Option<Task<()>>,
    ticking: bool,
    /// Drawn since the loop last looked.
    drawn: bool,
    paused: bool,
    hovering: bool,
    confirm: Option<Confirm>,
    sign_in: Option<signin::SignIn>,
    /// A sign-in as another login, while the current connection stays.
    switching: Option<Task<()>>,
    /// Logins saved for this server as other connections, Admin may use.
    siblings: Vec<signin::Sibling>,
    /// How far this Mac's clock is ahead of UTC, for times of day.
    offset: Option<i64>,
    /// What the last action did, said in the status line.
    said: Option<SharedString>,
    /// `SEQUELIZER_DEV_ADMIN_END`, waiting for the sessions to be read.
    dev_end: Option<String>,
    /// `SEQUELIZER_DEV_ADMIN_LOGIN`, waiting for Admin to sign in.
    dev_login: Option<String>,
    /// `SEQUELIZER_DEV_ADMIN_RUN`, waiting for its page's read.
    dev_run: Option<String>,
}

impl EventEmitter<AdminEvent> for AdminView {}

impl Focusable for AdminView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl AdminView {
    /// Admin for `place`: it looks up which login to sign in as, then
    /// opens its connection and reads.
    pub(super) fn new(place: Place, appearance: Appearance, cx: &Context<Self>) -> Self {
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            place,
            page: Page::from_dev(std::env::var("SEQUELIZER_DEV_ADMIN").ok().as_deref()),
            list: true,
            link: Link::SignIn,
            access: None,
            read: Read::Nothing,
            upkeep: Got::Nothing,
            settings: Got::Nothing,
            page_at: None,
            health: Got::Nothing,
            span: health::Span::from_dev(
                std::env::var("SEQUELIZER_DEV_ADMIN_SPAN").ok().as_deref(),
            ),
            readings: health::Readings::default(),
            roles: roles::RolesPage::default(),
            running: None,
            job_note: None,
            ran: None,
            listing: server::Listing::default(),
            reading: None,
            live: None,
            ticking: false,
            drawn: false,
            paused: false,
            hovering: false,
            confirm: None,
            sign_in: None,
            switching: None,
            siblings: Vec::new(),
            offset: None,
            said: None,
            dev_end: std::env::var("SEQUELIZER_DEV_ADMIN_END").ok(),
            dev_login: std::env::var("SEQUELIZER_DEV_ADMIN_LOGIN").ok(),
            dev_run: std::env::var("SEQUELIZER_DEV_ADMIN_RUN").ok(),
        };
        view.start(cx);
        view
    }

    /// Shows or hides the list of pages, with the window's ⌘B.
    pub(super) fn set_list(&mut self, list: bool, cx: &mut Context<Self>) {
        self.list = list;
        cx.notify();
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    const fn connection(&self) -> Option<&Connection> {
        match &self.link {
            Link::Open { connection, .. } => Some(connection),
            Link::Opening { .. } | Link::SignIn | Link::Failed(_) => None,
        }
    }

    /// The login Admin is signed in as, once it is.
    fn login(&self) -> Option<&str> {
        match &self.link {
            Link::Open { login, .. } => Some(login),
            Link::Opening { .. } | Link::SignIn | Link::Failed(_) => None,
        }
    }

    /// Reads what the page shows, unless a read is under way: the
    /// sessions and the server's upkeep for the overview, the sessions for
    /// Sessions, the upkeep (and a running job's progress) for
    /// Maintenance, the settings for Server settings.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        if self.reading.is_some() {
            return;
        }
        let page = self.page;
        if page == Page::Roles {
            // Read on opening and after a change, never on a clock.
            if self.roles_unread() {
                self.read_roles(cx);
            }
            return;
        }
        let activity =
            matches!(page, Page::Overview | Page::Sessions).then(|| connection.activity());
        // While a job runs, Maintenance reads only its progress every two
        // seconds; the upkeep is read again once it ends.
        let upkeep = match page {
            Page::Overview => true,
            Page::Maintenance => self.running.is_none() || self.upkeep.ready().is_none(),
            Page::Health | Page::Sessions | Page::Settings | Page::Roles | Page::Access => false,
        }
        .then(|| connection.upkeep());
        let settings = (page == Page::Settings).then(|| connection.settings());
        let health = (page == Page::Health).then(|| connection.health());
        let progress = self
            .running
            .as_ref()
            .and_then(|running| running.pid)
            .filter(|_| page == Page::Maintenance)
            .map(|pid| connection.progress(pid));
        if matches!(page, Page::Overview | Page::Health) {
            self.page_at = Some(Instant::now());
        }
        self.reading = Some(cx.spawn(async move |view, cx| {
            let activity = match activity {
                Some(reading) => Some(reading.await),
                None => None,
            };
            let upkeep = match upkeep {
                Some(reading) => Some(reading.await),
                None => None,
            };
            let settings = match settings {
                Some(reading) => Some(reading.await),
                None => None,
            };
            let health = match health {
                Some(reading) => Some(reading.await),
                None => None,
            };
            let progress = match progress {
                Some(reading) => reading.await.ok().flatten(),
                None => None,
            };
            view.update(cx, |view, cx| {
                let now = SystemTime::now();
                if let Some(read) = activity {
                    view.read = match read {
                        Ok(activity) => Read::Ready {
                            activity: Box::new(activity),
                            at: now,
                        },
                        Err(error) => Read::Failed(error.to_string().into()),
                    };
                }
                if let Some(read) = upkeep {
                    view.upkeep = got(read, now);
                    view.check_ran();
                }
                if let Some(read) = settings {
                    view.settings = got(read, now);
                }
                if let Some(read) = health {
                    view.health = got(read, now);
                    view.keep_reading(cx);
                }
                if let Some(running) = &mut view.running {
                    running.progress = progress;
                }
                view.reading = None;
                cx.emit(AdminEvent::Read);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Reads what this login may see and do.
    fn read_access(&self, cx: &Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        let reading = connection.access();
        cx.spawn(async move |view, cx| {
            let access = reading.await.ok();
            view.update(cx, |view, cx| {
                view.access = access;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the loop should be reading: on Sessions or the overview, or
    /// on Maintenance while a job runs; not paused, not under the pointer,
    /// and nothing open over the page.
    const fn wants_live(&self) -> bool {
        let page = match self.page {
            Page::Sessions | Page::Overview | Page::Health => true,
            Page::Maintenance => self.running.is_some(),
            Page::Settings | Page::Roles | Page::Access => false,
        };
        page && !self.paused && !self.hovering && self.confirm.is_none() && self.sign_in.is_none()
    }

    /// Starts the two-second loop if it isn't running. Called while
    /// drawing: being drawn is what keeps it alive.
    fn keep_live(&mut self, cx: &Context<Self>) {
        self.drawn = true;
        if self.ticking || !self.wants_live() || self.connection().is_none() {
            return;
        }
        self.ticking = true;
        self.live = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let go_on = view
                    .update(cx, |view, cx| {
                        let go_on = view.drawn && view.wants_live();
                        view.drawn = false;
                        if go_on && view.due() {
                            view.refresh(cx);
                        } else {
                            view.ticking = false;
                        }
                        go_on
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    /// Whether the page is due a read: the overview every ten seconds,
    /// Health every minute, the rest on every tick.
    fn due(&self) -> bool {
        let every = match self.page {
            Page::Overview => OVERVIEW_EVERY,
            Page::Health => HEALTH_EVERY,
            Page::Sessions | Page::Maintenance | Page::Settings | Page::Roles | Page::Access => {
                return true;
            }
        };
        self.page_at.is_none_or(|at| at.elapsed() >= every)
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.paused = !self.paused;
        cx.notify();
    }

    fn set_hovering(&mut self, hovering: bool, cx: &mut Context<Self>) {
        if self.hovering != hovering {
            self.hovering = hovering;
            cx.notify();
        }
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.emit(AdminEvent::Moved);
        // A read for the page left is dropped; this page reads now.
        self.reading = None;
        self.page_at = None;
        self.refresh(cx);
        cx.notify();
    }

    /// Shows one of Admin's pages: where an answer's link lands.
    pub(super) fn show_page(
        &mut self,
        page: sequelizer_context::AdminPage,
        cx: &mut Context<Self>,
    ) {
        use sequelizer_context::AdminPage as A;
        let page = match page {
            A::Overview => Page::Overview,
            A::Health => Page::Health,
            A::Sessions => Page::Sessions,
            A::Maintenance => Page::Maintenance,
            A::Settings => Page::Settings,
            A::Roles => Page::Roles,
            A::Access => Page::Access,
        };
        if self.page != page {
            self.show(page, cx);
        }
    }

    /// Shows Sessions and locks: where a Work screen's link lands.
    pub(super) fn show_sessions(&mut self, cx: &mut Context<Self>) {
        self.show(Page::Sessions, cx);
    }

    /// A time of day on this Mac's clock: "14:06:22".
    fn clock(&self, at: SystemTime) -> Option<String> {
        let offset = self.offset?;
        let utc = i64::try_from(at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs()).ok()?;
        let day = (utc + offset).rem_euclid(86_400);
        Some(format!(
            "{:02}:{:02}:{:02}",
            day / 3_600,
            (day % 3_600) / 60,
            day % 60
        ))
    }

    /// `SEQUELIZER_DEV_ADMIN_END=<pid>|blocker[!]|prevent`: asks to end
    /// that session (the head of the first chain, for `blocker`), or opens
    /// the timeout for the head's login, once the sessions are read; a
    /// trailing `!` presses the button too (with the database's name typed
    /// on production).
    fn dev_end(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Read::Ready { activity, .. } = &self.read else {
            return;
        };
        let (spec, press) = spec
            .strip_suffix('!')
            .map_or((spec, false), |spec| (spec, true));
        let head = activity.chains().first().map(|chain| chain.head);
        let action = match spec {
            "prevent" => head
                .and_then(|pid| activity.session(pid))
                .map(|s| Action::Timeout {
                    login: s.user.clone(),
                    everyone: false,
                    minutes: 5,
                }),
            "blocker" => head.map(|pid| Action::Signal {
                pid,
                signal: Signal::Terminate,
            }),
            pid => pid.parse().ok().map(|pid| Action::Signal {
                pid,
                signal: Signal::Terminate,
            }),
        };
        let Some(action) = action else {
            return;
        };
        self.ask(action, window, cx);
        if press {
            if let Some(field) = self.confirm.as_ref().and_then(|c| c.typed.as_ref()) {
                // Typed as the person would.
                let name = self.place.target.database.to_string();
                field.update(cx, |field, cx| field.set_text(&name, cx));
            }
            self.run(cx);
        }
    }
}

impl AdminView {
    /// `SEQUELIZER_DEV_ADMIN_LOGIN=<login>:<password>[!]`: opens the
    /// sign-in sheet with them typed, once Admin is signed in; a trailing
    /// `!` presses Sign in. Never kept in the Keychain from a window that
    /// isn't saved.
    fn dev_sign_in(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (spec, press) = spec
            .strip_suffix('!')
            .map_or((spec, false), |spec| (spec, true));
        let Some((login, password)) = spec.split_once(':') else {
            return;
        };
        self.open_sign_in(window, cx);
        if let Some(sheet) = &self.sign_in {
            sheet.type_in(login, password, cx);
        }
        if press {
            self.submit_sign_in(cx);
        }
    }
}

impl Render for AdminView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.read, Read::Ready { .. })
            && let Some(spec) = self.dev_end.take()
        {
            self.dev_end(&spec, window, cx);
        }
        if self.connection().is_some()
            && let Some(spec) = self.dev_login.take()
        {
            self.dev_sign_in(&spec, window, cx);
        }
        if let Some(spec) = self.dev_run.take()
            && !self.dev_run(&spec, window, cx)
        {
            self.dev_run = Some(spec);
        }
        if self.page == Page::Roles {
            self.ready_roles_fields(window, cx);
        }
        self.keep_live(cx);
        let palette = self.appearance.palette();
        let page = match self.page {
            Page::Overview => self.overview_page(palette, cx),
            Page::Health => self.health_page(palette, cx),
            Page::Sessions => self.sessions_page(palette, cx),
            Page::Maintenance => self.maintenance_page(palette, cx),
            Page::Settings => self.settings_page(palette, cx),
            Page::Roles => self.roles_page(palette, cx),
            Page::Access => self.access_page(palette, cx),
        };
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .when(self.list, |d| d.child(self.nav(palette, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.header(palette, cx))
                    .child(
                        div()
                            .id("admin-body")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .px(px(sessions::PAD))
                            .pb(px(sessions::PAD))
                            .child(page),
                    ),
            )
            .children(
                self.confirm
                    .as_ref()
                    .map(|confirm| self.confirm_view(confirm, palette, cx)),
            )
            .children(
                self.sign_in
                    .as_ref()
                    .map(|sign_in| self.sign_in_view(sign_in, palette, cx)),
            )
    }
}

fn got<T>(read: Result<T, sequelizer_pg::Error>, at: SystemTime) -> Got<T> {
    match read {
        Ok(value) => Got::Ready(Box::new(value), at),
        Err(error) => Got::Failed(error.to_string().into()),
    }
}

/// The window's target with another login.
fn as_login(target: &Target, user: &str) -> Target {
    Target {
        user: user.into(),
        // The rest is the window's, copied for Admin's own connection.
        ..target.clone()
    }
}
