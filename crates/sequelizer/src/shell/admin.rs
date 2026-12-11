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
mod sessions;
mod signin;

use std::time::{Duration, SystemTime};

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{Access, Activity, Applies, Signal};
use sequelizer_pg::admin::{idle_timeout_sql, signal_sql};

use crate::db::{Connection, Target};
use crate::field::TextField;
use crate::theme::Appearance;

pub(super) use signin::{Own, Place};

/// How often Sessions reads again while shown.
const EVERY: Duration = Duration::from_secs(2);

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AdminEvent {
    /// Keep this action in the audit log.
    Audit { sql: Box<str>, outcome: Box<str> },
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
    },
    /// Admin has no password to sign in with: the person gives a login.
    SignIn,
    Failed(Box<str>),
}

/// Admin's pages, down its own rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Sessions,
    Access,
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
        }
    }
}

/// The confirmation open over the page.
struct Confirm {
    action: Action,
    /// On production: where the database's name is typed.
    typed: Option<Entity<TextField>>,
    _typed: Option<Subscription>,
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
    link: Link,
    access: Option<Access>,
    read: Read,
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
            page: if std::env::var("SEQUELIZER_DEV_ADMIN").as_deref() == Ok("access") {
                Page::Access
            } else {
                Page::Sessions
            },
            link: Link::SignIn,
            access: None,
            read: Read::Nothing,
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
        };
        view.start(cx);
        view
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

    /// Reads the sessions now, unless a read is under way.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        if self.reading.is_some() {
            return;
        }
        let reading = connection.activity();
        self.reading = Some(cx.spawn(async move |view, cx| {
            let read = match reading.await {
                Ok(activity) => Read::Ready {
                    activity: Box::new(activity),
                    at: SystemTime::now(),
                },
                Err(error) => Read::Failed(error.to_string().into()),
            };
            view.update(cx, |view, cx| {
                view.read = read;
                view.reading = None;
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

    /// Whether the loop should be reading: on Sessions, not paused, not
    /// under the pointer, and nothing open over the page.
    const fn wants_live(&self) -> bool {
        matches!(self.page, Page::Sessions)
            && !self.paused
            && !self.hovering
            && self.confirm.is_none()
            && self.sign_in.is_none()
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
                        if go_on {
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
        if page == Page::Sessions {
            self.refresh(cx);
        }
        cx.notify();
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
        self.keep_live(cx);
        let palette = self.appearance.palette();
        let page = match self.page {
            Page::Sessions => self.sessions_page(palette, cx),
            Page::Access => self.access_page(palette, cx),
        };
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(palette, cx))
            .child(self.page_tabs(palette, cx))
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

/// The window's target with another login.
fn as_login(target: &Target, user: &str) -> Target {
    Target {
        user: user.into(),
        // The rest is the window's, copied for Admin's own connection.
        ..target.clone()
    }
}
