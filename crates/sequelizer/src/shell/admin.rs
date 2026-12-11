//! The Admin surface (the `A1 AdminHome` and `7a Activity` boards): the
//! server itself, in a tab of its own, tinted and titled "Admin" so a
//! screenshot says which surface it was. Admin actions never appear on a
//! Work screen; Work screens link here.
//!
//! Admin opens a connection of its own on first use, as the window's
//! login, so a query stuck in the person's session never holds up the
//! screen meant to unstick it, and an action never lands inside their
//! transaction. Each action shows its exact SQL first, asks for the
//! database's name on production, and goes to the audit log.
//!
//! Sessions refresh every two seconds only while drawn: the loop ends
//! when the tab is hidden, paused or hovered, and the next frame drawn
//! starts it again. Nothing is read while the tab is closed or behind
//! another.

mod sessions;

use std::future::Future;
use std::time::{Duration, SystemTime};

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{Activity, Signal};
use sequelizer_pg::admin::{Signalled, signal_sql};

use crate::db::{Connection, Credentials, Target};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::theme::Appearance;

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
    Opening { _task: Task<()> },
    Open(Box<Connection>),
    Failed(Box<str>),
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

/// A cancel or an end, shown with its SQL before it runs.
pub(super) struct Confirm {
    pid: i32,
    signal: Signal,
    sql: SharedString,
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

/// Who the view is for.
pub(super) struct Opened {
    /// The connection's name, as the window shows it.
    pub(super) label: Box<str>,
    pub(super) database: Box<str>,
    pub(super) production: bool,
    pub(super) appearance: Appearance,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "the live loop's independent conditions, each set by its own event"
)]
pub(super) struct AdminView {
    appearance: Appearance,
    focus: FocusHandle,
    label: SharedString,
    database: SharedString,
    production: bool,
    link: Link,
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
    /// What the last action did, said under the header.
    said: Option<SharedString>,
    /// `SEQUELIZER_DEV_ADMIN_END`, waiting for the sessions to be read.
    dev_end: Option<String>,
}

impl EventEmitter<AdminEvent> for AdminView {}

impl Focusable for AdminView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl AdminView {
    /// Opens Admin's connection to `target` and reads the sessions once
    /// it is open.
    pub(super) fn new(
        opened: Opened,
        target: impl Future<Output = Target> + 'static,
        credentials: Credentials,
        cx: &Context<Self>,
    ) -> Self {
        let task = cx.spawn(async move |view, cx| {
            let target = target.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let link = match opening.await {
                Ok(connection) => Link::Open(Box::new(connection)),
                Err(error) => Link::Failed(format!("Couldn't connect: {error}").into()),
            };
            view.update(cx, |view, cx| {
                view.link = link;
                view.refresh(cx);
            })
            .ok();
        });
        Self {
            appearance: opened.appearance,
            focus: cx.focus_handle(),
            label: opened.label.into(),
            database: opened.database.into(),
            production: opened.production,
            link: Link::Opening { _task: task },
            read: Read::Nothing,
            reading: None,
            live: None,
            ticking: false,
            drawn: false,
            paused: false,
            hovering: false,
            confirm: None,
            said: None,
            dev_end: std::env::var("SEQUELIZER_DEV_ADMIN_END").ok(),
        }
    }

    /// Admin with no way to open its connection: a connection opened
    /// without being saved has no password to sign in with again.
    pub(super) fn unavailable(opened: Opened, cx: &Context<Self>) -> Self {
        Self {
            appearance: opened.appearance,
            focus: cx.focus_handle(),
            label: opened.label.into(),
            database: opened.database.into(),
            production: opened.production,
            link: Link::Failed(
                "Admin opens a connection of its own, which needs this connection saved with its \
                 password. Save it from the Connections window, then open Admin again."
                    .into(),
            ),
            read: Read::Nothing,
            reading: None,
            live: None,
            ticking: false,
            drawn: false,
            paused: false,
            hovering: false,
            confirm: None,
            said: None,
            dev_end: std::env::var("SEQUELIZER_DEV_ADMIN_END").ok(),
        }
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    const fn connection(&self) -> Option<&Connection> {
        match &self.link {
            Link::Open(connection) => Some(connection),
            Link::Opening { .. } | Link::Failed(_) => None,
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

    /// Whether the loop should be reading: drawn, not paused, and not
    /// under the pointer.
    const fn wants_live(&self) -> bool {
        !self.paused && !self.hovering && self.confirm.is_none()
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

    /// Shows a cancel or an end for `pid`, with its SQL.
    fn ask(&mut self, pid: i32, signal: Signal, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let typed = self.production.then(|| {
            // The placeholder shows the name to type.
            let name = self.database.clone();
            cx.new(|cx| {
                TextField::new("", cx)
                    .mono()
                    .with_placeholder(name)
                    .with_appearance(appearance)
            })
        });
        let subscription = typed.as_ref().map(|field| {
            cx.subscribe_in(field, window, |view, _, event, _, cx| match event {
                FieldEvent::Submit => view.run_signal(cx),
                FieldEvent::Changed => cx.notify(),
            })
        });
        let focus = cx.focus_handle();
        match &typed {
            Some(field) => field.read(cx).focus_handle(cx).focus(window, cx),
            None => focus.focus(window, cx),
        }
        self.confirm = Some(Confirm {
            pid,
            signal,
            sql: signal_sql(signal, pid).into(),
            typed,
            _typed: subscription,
            focus,
            state: Step::Ready,
        });
        cx.notify();
    }

    fn close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Whether the confirmed action may run: not running, and on
    /// production the database's name typed exactly.
    fn may_run(&self, confirm: &Confirm, cx: &gpui::App) -> bool {
        let typed = confirm
            .typed
            .as_ref()
            .is_none_or(|field| field.read(cx).text() == self.database.as_ref());
        typed && confirm.state != Step::Running
    }

    /// Runs the confirmed signal on Admin's connection and keeps it in
    /// the audit log, whatever happened.
    fn run_signal(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        if !self.may_run(confirm, cx) {
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        let (pid, signal) = (confirm.pid, confirm.signal);
        let sending = connection.signal(pid, signal);
        let sql: Box<str> = confirm.sql.as_ref().into();
        cx.spawn(async move |view, cx| {
            let result = sending.await;
            view.update(cx, |view, cx| view.signalled(pid, signal, sql, result, cx))
                .ok();
        })
        .detach();
        if let Some(confirm) = &mut self.confirm {
            confirm.state = Step::Running;
        }
        cx.notify();
    }

    fn signalled(
        &mut self,
        pid: i32,
        signal: Signal,
        sql: Box<str>,
        result: Result<Signalled, sequelizer_pg::Error>,
        cx: &mut Context<Self>,
    ) {
        let outcome = match &result {
            Ok(Signalled::Sent) => "ok".to_owned(),
            Ok(Signalled::Gone) => "no such session: it had already ended".to_owned(),
            Err(error) => format!("error: {error}"),
        };
        cx.emit(AdminEvent::Audit {
            sql,
            outcome: outcome.into(),
        });
        match result {
            Ok(done) => {
                self.said = Some(sessions::done_words(pid, signal, done).into());
                self.confirm = None;
                self.refresh(cx);
            }
            Err(error) => {
                let refused = error.sql_state() == Some("42501");
                let words = if refused {
                    let login = match &self.read {
                        Read::Ready { activity, .. } => activity.login.to_string(),
                        Read::Nothing | Read::Failed(_) => String::new(),
                    };
                    sessions::refused_words(&login, &error.to_string())
                } else {
                    error.to_string()
                };
                if let Some(confirm) = &mut self.confirm {
                    confirm.state = Step::Failed(words.into());
                }
            }
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_ADMIN_END=<pid>|blocker[!]`: asks to end that
    /// session (the head of the first chain, for `blocker`) once the
    /// sessions are read; a trailing `!` presses End too (with the
    /// database's name typed on production).
    fn dev_end(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Read::Ready { activity, .. } = &self.read else {
            return;
        };
        let (spec, press) = spec
            .strip_suffix('!')
            .map_or((spec, false), |spec| (spec, true));
        let pid = if spec == "blocker" {
            activity.chains().first().map(|chain| chain.head)
        } else {
            spec.parse().ok()
        };
        let Some(pid) = pid else {
            return;
        };
        self.ask(pid, Signal::Terminate, window, cx);
        if press {
            if let Some(field) = self.confirm.as_ref().and_then(|c| c.typed.as_ref()) {
                // Typed as the person would.
                let name = self.database.to_string();
                field.update(cx, |field, cx| field.set_text(&name, cx));
            }
            self.run_signal(cx);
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
        self.keep_live(cx);
        let palette = self.appearance.palette();
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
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
                    .child(self.page(palette, cx)),
            )
            .children(
                self.confirm
                    .as_ref()
                    .map(|confirm| self.confirm_view(confirm, palette, cx)),
            )
    }
}
