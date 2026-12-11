//! An Admin action's confirmation: its exact SQL, what it will do, why
//! this login may, and on production the database's name to type. The
//! server has the last word: a refusal is shown here, with what would
//! allow it, and kept in the audit log like any other outcome.

use gpui::{
    AnyElement, Context, Div, Focusable as _, IntoElement, ParentElement, Styled, Window, div,
    prelude::*, px, rgb, rgba,
};
use sequelizer_engine::admin::{AreaKey, Signal};
use sequelizer_pg::admin::{Signalled, idle_timeout_undo_sql};

use super::sessions::{allowed_because, consequence, done_words, refused_words};
use super::{Action, AdminEvent, AdminView, Confirm, Read, Step};
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow, segmented};

/// The idle timeouts offered, in minutes.
const MINUTES: [(u32, &str, Option<u32>); 3] =
    [(1, "1 min", None), (5, "5 min", None), (15, "15 min", None)];

/// How an action ended.
enum Done {
    Signalled(Signalled),
    Set,
    Changed,
}

impl AdminView {
    /// Shows `action` with its SQL, waiting for the person.
    pub(super) fn ask(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let typed = self.place.production.then(|| {
            // The placeholder shows the name to type.
            let name = self.place.target.database.to_string();
            cx.new(|cx| {
                TextField::new("", cx)
                    .mono()
                    .with_placeholder(name)
                    .with_appearance(appearance)
            })
        });
        let subscription = typed.as_ref().map(|field| {
            cx.subscribe_in(field, window, |view, _, event, _, cx| match event {
                FieldEvent::Submit => view.run(cx),
                FieldEvent::Changed => cx.notify(),
            })
        });
        let value = match &action {
            Action::Setting { value, .. } => {
                let text = value.as_deref().unwrap_or_default();
                Some(cx.new(|cx| {
                    TextField::new(text, cx)
                        .mono()
                        .with_placeholder("its new value")
                        .with_appearance(appearance)
                }))
            }
            Action::Signal { .. }
            | Action::Timeout { .. }
            | Action::Job(_)
            | Action::CreateStatementStats
            | Action::CreateRole(_) => None,
        };
        let value_events = value.as_ref().map(|field| {
            cx.subscribe_in(field, window, |view, field, event, _, cx| match event {
                FieldEvent::Submit => view.run(cx),
                FieldEvent::Changed => {
                    let text: Box<str> = field.read(cx).text().into();
                    view.revalue(Some(text), cx);
                }
            })
        });
        let focus = cx.focus_handle();
        match (&value, &typed) {
            (Some(field), _) | (None, Some(field)) => {
                field.read(cx).focus_handle(cx).focus(window, cx);
            }
            (None, None) => focus.focus(window, cx),
        }
        self.confirm = Some(Confirm {
            action,
            typed,
            _typed: subscription,
            value,
            _value: value_events,
            focus,
            state: Step::Ready,
        });
        cx.notify();
    }

    pub(super) fn close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            .is_none_or(|field| field.read(cx).text() == &*self.place.target.database);
        let valued = match &confirm.action {
            Action::Setting {
                value: Some(value), ..
            } => !value.trim().is_empty(),
            _ => true,
        };
        typed && valued && confirm.state != Step::Running
    }

    /// Changes the setting's new value being confirmed (`None`: back to
    /// its default).
    pub(super) fn revalue(&mut self, value: Option<Box<str>>, cx: &mut Context<Self>) {
        if let Some(Confirm {
            action: Action::Setting { value: v, .. },
            state,
            ..
        }) = &mut self.confirm
        {
            *v = value;
            *state = Step::Ready;
        }
        cx.notify();
    }

    /// Changes the timeout being confirmed: whose sessions, how long.
    fn retime(&mut self, everyone: Option<bool>, minutes: Option<u32>, cx: &mut Context<Self>) {
        if let Some(Confirm {
            action:
                Action::Timeout {
                    everyone: e,
                    minutes: m,
                    ..
                },
            state,
            ..
        }) = &mut self.confirm
        {
            *e = everyone.unwrap_or(*e);
            *m = minutes.unwrap_or(*m);
            *state = Step::Ready;
        }
        cx.notify();
    }

    /// Runs the confirmed action on Admin's connection and keeps it in
    /// the audit log, whatever happened.
    pub(super) fn run(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        if !self.may_run(confirm, cx) {
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        let sql: Box<str> = confirm.action.sql(&self.place.target.database).into();
        let action = confirm.action.clone();
        let task = match &action {
            Action::Job(job) => {
                self.start_job(job, cx);
                return;
            }
            Action::CreateRole(plan) => {
                let creating = connection.create_role(Box::clone(plan));
                cx.spawn(async move |view, cx| {
                    let result = creating.await.map(|()| Done::Changed);
                    view.update(cx, |view, cx| view.finished(&action, sql, result, cx))
                        .ok();
                })
            }
            Action::CreateStatementStats => {
                let creating = connection.create_statement_stats();
                cx.spawn(async move |view, cx| {
                    let result = creating.await.map(|()| Done::Changed);
                    view.update(cx, |view, cx| view.finished(&action, sql, result, cx))
                        .ok();
                })
            }
            Action::Setting { name, value } => {
                let changing = connection.change_setting(name.clone(), value.clone());
                cx.spawn(async move |view, cx| {
                    let result = changing.await.map(|()| Done::Changed);
                    view.update(cx, |view, cx| view.finished(&action, sql, result, cx))
                        .ok();
                })
            }
            Action::Signal { pid, signal } => {
                let sending = connection.signal(*pid, *signal);
                cx.spawn(async move |view, cx| {
                    let result = sending.await.map(Done::Signalled);
                    view.update(cx, |view, cx| view.finished(&action, sql, result, cx))
                        .ok();
                })
            }
            Action::Timeout {
                login,
                everyone,
                minutes,
            } => {
                let setting =
                    connection.set_idle_timeout(Action::applies(login, *everyone), *minutes);
                cx.spawn(async move |view, cx| {
                    let result = setting.await.map(|()| Done::Set);
                    view.update(cx, |view, cx| view.finished(&action, sql, result, cx))
                        .ok();
                })
            }
        };
        task.detach();
        if let Some(confirm) = &mut self.confirm {
            confirm.state = Step::Running;
        }
        cx.notify();
    }

    fn finished(
        &mut self,
        action: &Action,
        sql: Box<str>,
        result: Result<Done, sequelizer_pg::Error>,
        cx: &mut Context<Self>,
    ) {
        let outcome = match &result {
            Ok(Done::Signalled(Signalled::Gone)) => {
                "no such session: it had already ended".to_owned()
            }
            Ok(Done::Signalled(Signalled::Sent) | Done::Set | Done::Changed) => "ok".to_owned(),
            Err(error) => format!("error: {error}"),
        };
        cx.emit(AdminEvent::Audit {
            sql,
            outcome: outcome.into(),
        });
        match result {
            Ok(done) => {
                self.said = Some(
                    match (action, done) {
                        (Action::Signal { pid, signal }, Done::Signalled(done)) => {
                            done_words(*pid, *signal, done)
                        }
                        (Action::Setting { name, value }, _) => match value {
                            Some(value) => format!("{name} is now {value}."),
                            None => format!("{name} is back to its default."),
                        },
                        (Action::CreateRole(plan), _) => {
                            format!("Role {} is created.", plan.name())
                        }
                        (Action::CreateStatementStats, _) => {
                            "The statement statistics are created: they count from now.".to_owned()
                        }
                        (Action::Timeout { .. } | Action::Job(_), _)
                        | (Action::Signal { .. }, Done::Set | Done::Changed) => {
                            "The timeout is set for new sessions.".to_owned()
                        }
                    }
                    .into(),
                );
                self.confirm = None;
                if matches!(action, Action::CreateRole(_)) {
                    self.role_created(cx);
                } else {
                    self.refresh(cx);
                }
            }
            Err(error) => {
                let words = if error.sql_state() == Some("42501") {
                    let area = match action {
                        Action::Signal { .. } => AreaKey::EndSession,
                        Action::Timeout { .. } | Action::CreateRole(_) => AreaKey::Roles,
                        Action::Job(_) => AreaKey::Maintenance,
                        Action::Setting { .. } | Action::CreateStatementStats => AreaKey::Settings,
                    };
                    let needs = self
                        .access
                        .as_ref()
                        .and_then(|access| access.area(area))
                        .and_then(|area| area.needs.as_deref());
                    match (action, needs, self.access.as_ref()) {
                        // Full access, refused anyway: the server's rule
                        // for this one role or database, and its remedy.
                        (
                            Action::Timeout {
                                login, everyone, ..
                            },
                            None,
                            Some(access),
                        ) => format!(
                            "The server refused: {error}. {}",
                            sequelizer_pg::admin::idle_timeout_refused(
                                &Action::applies(login, *everyone),
                                &access.login,
                                &self.place.target.database,
                            )
                        ),
                        _ => refused_words(&error.to_string(), needs),
                    }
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

    /// The confirmation's title and what it says the action will do.
    fn confirm_parts(
        &self,
        confirm: &Confirm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> (String, Div) {
        let on_production = if self.place.production {
            " on production"
        } else {
            ""
        };
        match &confirm.action {
            Action::Signal { pid, signal } => (
                format!(
                    "{} {pid}{on_production}?",
                    match signal {
                        Signal::Terminate => "End session",
                        Signal::Cancel => "Cancel the query of session",
                    }
                ),
                self.signal_body(*pid, *signal, palette),
            ),
            Action::Timeout { login, .. } => (
                format!("End {login}'s idle transactions{on_production}?"),
                self.timeout_body(confirm, palette, cx),
            ),
            Action::Job(job) => (
                format!("{}{on_production}?", job.title),
                self.job_body(job, palette),
            ),
            Action::Setting { name, .. } => (
                format!("Change {name}{on_production}?"),
                self.setting_body(confirm, palette, cx),
            ),
            Action::CreateStatementStats => (
                format!("Create the statement statistics{on_production}?"),
                Self::create_stats_body(palette),
            ),
            Action::CreateRole(plan) => (
                format!("Create this role{on_production}?"),
                Self::create_role_body(plan, palette),
            ),
        }
    }

    /// The confirmation over the page.
    pub(super) fn confirm_view(
        &self,
        confirm: &Confirm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (title, body) = self.confirm_parts(confirm, palette, cx);
        let card = div()
            .id("admin-confirm")
            .track_focus(&confirm.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_confirm(window, cx);
                }
            }))
            .w(px(600.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .when(self.place.production, |d| {
                d.border_t_4().border_color(rgb(palette.production))
            })
            .shadow(popover_shadow(palette))
            .child(div().title().semibold().child(title))
            .child(sql_block(
                confirm.action.sql(&self.place.target.database),
                palette,
            ))
            .child(body)
            .children(match &confirm.state {
                Step::Failed(message) => Some(
                    div()
                        .body()
                        .text_color(rgb(palette.danger))
                        .debug_selector(|| "admin-confirm-error".to_owned())
                        .child(message.to_string()),
                ),
                Step::Ready | Step::Running => None,
            })
            .children(confirm.typed.as_ref().map(|field| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Type the database's name to confirm"),
                    )
                    // Entity handles are cheap references.
                    .child(field.clone())
            }))
            .child(Self::confirm_buttons(
                confirm,
                self.may_run(confirm, cx),
                palette,
                cx,
            ));
        div()
            .id("admin-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
            .into_any_element()
    }

    /// What a cancel or an end will do, and why this login may.
    fn signal_body(&self, pid: i32, signal: Signal, palette: &Palette) -> Div {
        let (session, waiting) = match &self.read {
            Read::Ready { activity, .. } => (
                activity.session(pid),
                activity
                    .chains()
                    .iter()
                    .find(|chain| chain.head == pid)
                    .map_or(0, |chain| chain.waiters.len()),
            ),
            Read::Nothing | Read::Failed(_) => (None, 0),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().child(consequence(signal, session, waiting)))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{} Kept in this Mac's audit log.",
                        allowed_because(self.access.as_ref(), pid, session)
                    )),
            )
    }

    /// Whose sessions and how long, what it will do, and how to undo it.
    fn timeout_body(&self, confirm: &Confirm, palette: &Palette, cx: &Context<Self>) -> Div {
        let Action::Timeout {
            login,
            everyone,
            minutes,
        } = &confirm.action
        else {
            return div();
        };
        let database = &*self.place.target.database;
        let undo = idle_timeout_undo_sql(&Action::applies(login, *everyone), database);
        let whose = if *everyone {
            format!("every login's new sessions on {database}")
        } else {
            format!("{login}'s new sessions")
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(segmented(
                        palette,
                        "admin-timeout-whose",
                        [
                            (false, "Only this login", None),
                            (true, "Everyone on this database", None),
                        ],
                        *everyone,
                        cx,
                        |view: &mut Self, everyone, _, cx| view.retime(Some(everyone), None, cx),
                    ))
                    .child(segmented(
                        palette,
                        "admin-timeout-minutes",
                        MINUTES,
                        *minutes,
                        cx,
                        |view: &mut Self, minutes, _, cx| view.retime(None, Some(minutes), cx),
                    )),
            )
            .child(div().body().child(format!(
                "From now on, {whose} end a transaction left idle for {minutes} min, with \
                 “terminating connection due to idle-in-transaction timeout”, so a forgotten \
                 transaction can't hold locks for long. Sessions already open keep their \
                 setting until they reconnect: this doesn't end the one holding locks now."
            )))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "The server checks that {} may change these defaults. Kept in this \
                         Mac's audit log. To undo it later: {undo}",
                        self.login().unwrap_or("this login")
                    )),
            )
    }

    fn confirm_buttons(confirm: &Confirm, may: bool, palette: &Palette, cx: &Context<Self>) -> Div {
        let running = confirm.state == Step::Running;
        let label = match (&confirm.action, running) {
            (Action::Job(_), true) => "Opening a connection…".to_owned(),
            (_, true) => "Sending…".to_owned(),
            (Action::Job(_), false) => "Run".to_owned(),
            (Action::CreateStatementStats, false) => "Create".to_owned(),
            (Action::CreateRole(_), false) => "Create role".to_owned(),
            (Action::Setting { value: Some(_), .. }, false) => "Set and reload".to_owned(),
            (Action::Setting { value: None, .. }, false) => "Reset and reload".to_owned(),
            (
                Action::Signal {
                    pid,
                    signal: Signal::Terminate,
                },
                false,
            ) => format!("End session {pid}"),
            (
                Action::Signal {
                    signal: Signal::Cancel,
                    ..
                },
                false,
            ) => "Cancel the query".to_owned(),
            (Action::Timeout { minutes, .. }, false) => format!("Set {minutes} min"),
        };
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("admin-keep", "Keep it")
                    .kind(Kind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .debug_selector(|| "admin-keep".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.close_confirm(window, cx))),
            )
            .child(
                Button::new("admin-run", label)
                    .kind(Kind::Primary)
                    .disabled(!may)
                    .render(palette)
                    .debug_selector(|| "admin-run".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.run(cx))),
            )
    }
}

fn sql_block(sql: String, palette: &Palette) -> Div {
    div()
        .p(px(S3))
        .rounded(px(RADIUS))
        .bg(rgb(palette.stripe))
        .mono()
        .child(sql)
}
