//! Maintenance (the `V_AdminMaint` board): what this database needs by
//! hand, most urgent first, each with why, its exact SQL, the lock it
//! takes and what that does to others. Run asks first (the database's name
//! on production), then runs the job on a connection of its own, so Admin
//! keeps working and shows how far it has got; Stop cancels it. A login
//! that may not run a job is told what it would take, in Run's place.

use std::time::Instant;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, IntoElement, ParentElement, SharedString, Styled,
    Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{AreaKey, Job, Progress, Urgency, WorkKind};

use super::sessions::{held_for, note_card};
use super::{Action, AdminEvent, AdminView, Got, Step};
use crate::db::Connection;
use crate::io::Io;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};

/// What came of the last job, shown over the jobs.
pub(super) struct JobNote {
    title: &'static str,
    words: SharedString,
    /// It failed (the danger colour), rather than did less than meant.
    failed: bool,
}

/// A job under way, on its own connection.
pub(super) struct Running {
    pub(super) job: Job,
    connection: Option<Box<Connection>>,
    /// Its session on the server, to follow its progress.
    pub(super) pid: Option<i32>,
    started: Instant,
    pub(super) progress: Option<Progress>,
    stopping: bool,
    /// Dropping it (closing Admin) closes the connection, and the server
    /// stops the job within two seconds.
    _task: Task<()>,
}

impl AdminView {
    /// Opens a connection as Admin's login and runs `job` on it.
    pub(super) fn start_job(&mut self, job: &Job, cx: &mut Context<Self>) {
        let refuse = |view: &mut Self, words: String, cx: &mut Context<Self>| {
            if let Some(confirm) = &mut view.confirm {
                confirm.state = Step::Failed(words.into());
            }
            cx.notify();
        };
        if let Some(running) = &self.running {
            let words = format!("One job at a time: {} is still running.", running.job.title);
            return refuse(self, words, cx);
        }
        let Some((target, credentials)) = self.like_admin(cx) else {
            let words =
                "Admin's login has no password kept to open a second connection with.".to_owned();
            return refuse(self, words, cx);
        };
        let work = job.work.clone();
        let task = cx.spawn(async move |view, cx| {
            let target = target.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let connection = match opening.await {
                Ok(connection) => connection,
                Err(error) => {
                    view.update(cx, |view, cx| {
                        view.running = None;
                        let words = format!("Couldn't open a connection for it: {error}");
                        refuse(view, words, cx);
                    })
                    .ok();
                    return;
                }
            };
            let pid = connection.backend_pid().await.ok();
            let running = connection.run_work(work);
            view.update(cx, |view, cx| view.job_started(connection, pid, cx))
                .ok();
            let result = running.await;
            view.update(cx, |view, cx| view.job_finished(&result, cx))
                .ok();
        });
        self.job_note = None;
        self.running = Some(Running {
            // The job's words, kept to show while it runs and to audit.
            job: job.clone(),
            connection: None,
            pid: None,
            started: Instant::now(),
            progress: None,
            stopping: false,
            _task: task,
        });
        if let Some(confirm) = &mut self.confirm {
            confirm.state = Step::Running;
        }
        cx.notify();
    }

    fn job_started(&mut self, connection: Connection, pid: Option<i32>, cx: &mut Context<Self>) {
        if let Some(running) = &mut self.running {
            running.connection = Some(Box::new(connection));
            running.pid = pid;
            running.started = Instant::now();
        }
        self.confirm = None;
        self.said = None;
        self.refresh(cx);
        // `SEQUELIZER_DEV_ADMIN_STOP=<seconds>` presses Stop that long after
        // the job starts, to see progress and Stop on screen.
        if let Some(after) = std::env::var("SEQUELIZER_DEV_ADMIN_STOP")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
        {
            // Detached on purpose: it does nothing if the job ended first.
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(after))
                    .await;
                view.update(cx, Self::stop_job).ok();
            })
            .detach();
        }
    }

    fn job_finished(&mut self, result: &Result<(), sequelizer_pg::Error>, cx: &mut Context<Self>) {
        let Some(running) = self.running.take() else {
            return;
        };
        let took = held_for(running.started.elapsed());
        let title = &running.job.title;
        let outcome = match result {
            Ok(()) => {
                self.said = Some(format!("{title}: done in {took}.").into());
                self.ran = Some(running.job.work.clone());
                "ok".to_owned()
            }
            Err(error) if error.sql_state() == Some("57014") => {
                self.said = Some(
                    format!("{title}: stopped after {took}. What it had done stays done.").into(),
                );
                "stopped".to_owned()
            }
            Err(error) => {
                self.job_note = Some(JobNote {
                    title: "The last job didn't finish",
                    words: self.job_error_words(title, error).into(),
                    failed: true,
                });
                format!("error: {error}")
            }
        };
        cx.emit(AdminEvent::Audit {
            sql: Box::clone(&running.job.sql),
            outcome: outcome.into(),
        });
        self.refresh(cx);
        cx.notify();
    }

    /// Once the upkeep is read after a vacuum: if the dead rows it was to
    /// clear are still counted, says why, in place of "done".
    pub(super) fn check_ran(&mut self) {
        let Some(work) = self.ran.take() else {
            return;
        };
        let still = work.kind == WorkKind::Vacuum
            && self
                .upkeep
                .ready()
                .is_some_and(|upkeep| upkeep.jobs.iter().any(|job| job.work == work));
        if still {
            self.said = None;
            self.job_note = Some(JobNote {
                title: "The vacuum ran, but the dead rows are still there",
                words: format!(
                    "On {}.{}, a transaction that began before the rows were deleted can still \
                     see them, so they can't be cleared yet. Look in Sessions and locks for one \
                     open a long time, then run the vacuum again.",
                    work.schema, work.table
                )
                .into(),
                failed: false,
            });
        }
    }

    fn job_error_words(&self, title: &str, error: &sequelizer_pg::Error) -> String {
        match error.sql_state() {
            Some("55P03") => format!(
                "{title} couldn't get its lock within 10 s: something else holds it (another \
                 vacuum, or a long transaction). Nothing was changed; try again later."
            ),
            Some("42501") => {
                let needs = self
                    .access
                    .as_ref()
                    .and_then(|access| access.area(AreaKey::Maintenance))
                    .and_then(|area| area.needs.as_deref());
                format!(
                    "{title}: {}",
                    super::sessions::refused_words(&error.to_string(), needs)
                )
            }
            _ => format!("{title} failed: {error}"),
        }
    }

    fn stop_job(&mut self, cx: &mut Context<Self>) {
        let Some(running) = &mut self.running else {
            return;
        };
        if let Some(connection) = &running.connection {
            // The cancel's own task finishes by itself; the job's end
            // arrives as a cancelled statement.
            drop(connection.cancel(cx.global::<Io>()));
            running.stopping = true;
        }
        cx.notify();
    }

    pub(super) fn maintenance_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let upkeep = match &self.upkeep {
            Got::Ready(upkeep, _) => upkeep,
            Got::Failed(message) => {
                return note_card(
                    "What needs doing couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        let closed = upkeep.jobs.iter().filter(|job| !job.may).count();
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(self.job_note.as_ref().map(|note| {
                let ink = if note.failed {
                    palette.danger
                } else {
                    palette.warning
                };
                note_card(note.title, note.words.to_string(), ink, palette)
            }))
            .children(
                (closed > 0).then(|| self.closed_card(closed, upkeep.jobs.len(), palette, cx)),
            )
            .child(if upkeep.jobs.is_empty() {
                note_card(
                    "✓ Nothing needs maintenance by hand",
                    "Autovacuum is keeping up: no table has many dead rows, old unfrozen rows or \
                     stale statistics."
                        .to_owned(),
                    palette.ok,
                    palette,
                )
            } else {
                self.jobs_card(&upkeep.jobs, palette, cx)
            })
            .child(
                div()
                    .p(px(S4))
                    .rounded(px(RADIUS_LARGE))
                    .bg(rgb(palette.work))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "Run shows the SQL and its lock again before anything runs{}. A job runs \
                         on a connection of its own: Admin keeps working, Stop cancels it, and \
                         closing Admin stops it. Each run is kept in this Mac's audit log with \
                         its SQL, the login and the time. Nothing here runs on a schedule.",
                        if self.place.production {
                            format!(", and asks you to type {}", self.place.target.database)
                        } else {
                            String::new()
                        }
                    )),
            )
            .into_any_element()
    }

    /// Said once over the jobs when this login may not run some of them.
    fn closed_card(
        &self,
        closed: usize,
        all: usize,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let login = self.login().unwrap_or("This login");
        let needs = self
            .access
            .as_ref()
            .and_then(|access| access.area(AreaKey::Maintenance))
            .and_then(|area| area.needs.as_deref());
        let which = if closed == all {
            "any of these".to_owned()
        } else {
            format!("{closed} of these")
        };
        super::sessions::note_card_with(
            "Some jobs need more rights than this login has",
            format!(
                "{login} may not run {which}: a table's owner or a login with the rights to \
                 maintain it may. Their SQL is here to copy for someone who can.{}",
                needs.map_or_else(String::new, |needs| {
                    let end = if needs.ends_with([';', '.']) { "" } else { "." };
                    format!(" A DBA can run {needs}{end}")
                })
            ),
            palette.warning,
            self.reconnect_button("admin-maint-sibling", palette, cx),
            palette,
        )
    }

    fn jobs_card(&self, jobs: &[Job], palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let head = div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .gap(px(S3))
            .small()
            .semibold()
            .text_color(rgb(palette.muted))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(div().flex_1().child("Action"))
            .child(div().flex_1().child("SQL"))
            .child(div().flex_1().child("Lock and impact"))
            .child(div().w(px(ACTIONS)));
        crate::shell::table::card(palette)
            .debug_selector(|| "admin-jobs".to_owned())
            .flex()
            .flex_col()
            .child(head)
            .children(
                jobs.iter()
                    .enumerate()
                    .map(|(index, job)| self.job_row(index, job, palette, cx)),
            )
            .into_any_element()
    }

    fn job_row(&self, index: usize, job: &Job, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_start()
            .gap(px(S3))
            .when(index > 0, |d| {
                d.border_t_1().border_color(rgb(palette.line))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(urgency_chip(job.urgency, palette))
                            .child(div().body().semibold().child(job.title.to_string())),
                    )
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(job.why.to_string()),
                    ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    div()
                        .p(px(S2))
                        .rounded(px(RADIUS))
                        .bg(rgb(palette.stripe))
                        .mono()
                        .child(job.sql.to_string()),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().mono().child(job.lock.to_string()))
                    .child(
                        div()
                            .body()
                            .text_color(rgb(palette.muted))
                            .child(job.impact.to_string()),
                    ),
            )
            .child(self.job_actions(index, job, palette, cx))
    }

    /// Run and Copy SQL; while this job runs, how far it has got and Stop;
    /// for a login that may not, the reason in Run's place.
    fn job_actions(&self, index: usize, job: &Job, palette: &Palette, cx: &Context<Self>) -> Div {
        let cell = div()
            .w(px(ACTIONS))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(S1));
        let sql = SharedString::from(job.sql.to_string());
        let copy = Button::new(SharedString::from(format!("job-{index}-copy")), "Copy SQL")
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(sql.to_string()));
            });
        if let Some(running) = self.running.as_ref().filter(|r| r.job.work == job.work) {
            return cell
                .child(
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.accent))
                        .debug_selector(|| "admin-job-running".to_owned())
                        .child(running_words(running)),
                )
                .child(
                    Button::new(SharedString::from(format!("job-{index}-stop")), "Stop")
                        .kind(Kind::Secondary)
                        .small()
                        .disabled(running.stopping || running.connection.is_none())
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.stop_job(cx))),
                );
        }
        if !job.may {
            return cell
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("This login may not run it."),
                )
                .child(copy);
        }
        let busy = self.running.is_some();
        // The job's words, copied into the confirmation.
        let asked = Box::new(job.clone());
        cell.child(
            Button::new(SharedString::from(format!("job-{index}-run")), "Run…")
                .kind(Kind::Secondary)
                .small()
                .disabled(busy)
                .render(palette)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.ask(Action::Job(asked.clone()), window, cx);
                })),
        )
        .children(busy.then(|| {
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child("One job at a time.")
        }))
        .child(copy)
    }

    /// What a job will do, before it runs.
    pub(super) fn job_body(&self, job: &Job, palette: &Palette) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().child(job.why.to_string()))
            .child(
                div()
                    .body()
                    .child(format!("Takes {}. {}", job.lock, job.impact)),
            )
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "Runs as {} on a connection of its own, with no statement timeout and \
                         10 s to get its lock. Stop cancels it. Kept in this Mac's audit log.",
                        self.login().unwrap_or("this login")
                    )),
            )
    }

    /// `SEQUELIZER_DEV_ADMIN_RUN=<n>[!]` asks to run Maintenance's job n
    /// (from 1); `set:<name>[=<value>][!]` asks to change a setting;
    /// `create` asks to create the statement statistics (on Health);
    /// `role:<name>[:<group>]` fills New role and asks to create it;
    /// `count:<role>` counts the first secured table's rows as it. A
    /// trailing `!` presses the button too (with the database's name typed
    /// on production). False until what it needs has been read.
    pub(super) fn dev_run(
        &mut self,
        spec: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (spec, press) = spec
            .strip_suffix('!')
            .map_or((spec, false), |spec| (spec, true));
        if spec == "draft" {
            return self.dev_draft(cx);
        }
        if let Some(role) = spec.strip_prefix("ticket:") {
            return self.dev_new_role(role, true, window, cx);
        }
        if let Some(role) = spec.strip_prefix("role:") {
            if !self.dev_new_role(role, false, window, cx) {
                return false;
            }
            if press {
                self.run(cx);
            }
            return true;
        }
        if let Some(role) = spec.strip_prefix("count:") {
            return self.dev_count(role, cx);
        }
        let action = if spec == "create" {
            if self.health.ready().is_none() {
                return false;
            }
            Action::CreateStatementStats
        } else if let Some(setting) = spec.strip_prefix("set:") {
            let Some(settings) = self.settings.ready() else {
                return false;
            };
            let (name, value) = setting
                .split_once('=')
                .map_or((setting, None), |(n, v)| (n, Some(v)));
            let Some(found) = settings.iter().find(|s| &*s.name == name) else {
                return true;
            };
            Action::Setting {
                name: Box::clone(&found.name),
                value: Some(value.map_or_else(
                    || {
                        found
                            .suggest
                            .clone()
                            .unwrap_or_else(|| Box::clone(&found.value))
                    },
                    Into::into,
                )),
            }
        } else {
            let Some(upkeep) = self.upkeep.ready() else {
                return false;
            };
            let job = spec
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| upkeep.jobs.get(i));
            let Some(job) = job else {
                return true;
            };
            Action::Job(Box::new(job.clone()))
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
        true
    }
}

/// The width of a job's buttons.
const ACTIONS: f32 = 150.;

/// "Running for 2 m 10 s · scanning heap 41%".
fn running_words(running: &Running) -> String {
    if running.connection.is_none() {
        return "Opening a connection…".to_owned();
    }
    let took = held_for(running.started.elapsed());
    let progress = running.progress.as_ref().map_or_else(String::new, |p| {
        match p.done.saturating_mul(100).checked_div(p.total) {
            Some(share) => format!(" · {} {share}%", p.phase),
            None => format!(" · {}", p.phase),
        }
    });
    if running.stopping {
        format!("Stopping… {took}{progress}")
    } else {
        format!("Running for {took}{progress}")
    }
}

/// How urgent, as a chip: most urgent in the danger colour.
pub(super) fn urgency_chip(urgency: Urgency, palette: &Palette) -> Div {
    let ink = match urgency {
        Urgency::Now | Urgency::ThisWeek => palette.danger,
        Urgency::Soon => palette.warning,
        Urgency::Tidy => palette.accent,
    };
    div()
        .flex_none()
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.chip))
        .small()
        .semibold()
        .text_color(rgb(ink))
        .child(urgency.words())
}
