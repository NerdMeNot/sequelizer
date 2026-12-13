//! Settings › AI access › the AI's own login, from the design's `AiAccess`
//! board (login): a PostgreSQL login that can read the schemas the person
//! chooses and nothing else, so the database stops the AI even if
//! Sequelizer has a bug.
//!
//! Creating it is an Admin action. The page connects as the person only
//! when it opens, reads the schemas and the login's current grants, and
//! shows the SQL. The person runs it (if their login may create roles) or
//! copies it for their DBA. Then the app logs in as the AI's login and
//! asks the server what it can do; anything beyond reading means the AI
//! won't use it, and never falls back to the person's login.

use std::time::SystemTime;

use gpui::{
    ClipboardItem, Context, Div, ParentElement, SharedString, Styled, Task, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::{ObjectKind, Surface};
use sequelizer_pg::{Limits, LoginProblem};
use sequelizer_store::{Actor, Audit, Scope};

use super::access::Conn;
use super::{Page, Saved, Settings, card, heading, note};
use crate::db::{self, AiLoginReady, Connection, Credentials, Password};
use crate::io::Io;
use crate::local::Local;
use crate::secrets::Secrets;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, badge, dot};
use crate::windows;

/// The role the app suggests for the AI.
const ROLE: &str = "sequelizer_ai";

/// The person's connection, opened for this page.
enum Stage {
    Connecting {
        _task: Task<()>,
    },
    Failed(Box<str>),
    Ready {
        /// Boxed: the other stages are a few words.
        connection: Box<Connection>,
        /// Each schema, and how many tables it holds.
        schemas: Vec<(Box<str>, usize)>,
    },
}

/// The SQL for the chosen schemas.
enum Planned {
    Nothing,
    Planning { _task: Task<()> },
    Ready(AiLoginReady),
    Failed(Box<str>),
}

/// Running the plan, or copying it.
enum Applying {
    Idle,
    Busy { _task: Task<()> },
    Done(&'static str),
    Failed(Box<str>),
}

/// Logging in as the AI's login and asking what it can do.
enum Checks {
    NotYet,
    Checking { _task: Task<()> },
    Done(Vec<LoginProblem>),
    Failed(Box<str>),
}

/// The login page's state, for one connection, while it is open.
pub(super) struct LoginPage {
    pub id: i64,
    stage: Stage,
    chosen: Vec<Box<str>>,
    /// Made for this visit. Kept in the Keychain once the plan is run or
    /// copied; the server only ever gets its SCRAM verifier.
    password: Box<str>,
    planned: Planned,
    applying: Applying,
    checks: Checks,
}

/// Where the person's password comes from: the Keychain, or for a
/// development run `SEQUELIZER_DEV_PASSWORD`, as the work window does.
fn credentials(id: i64) -> Credentials {
    match std::env::var("SEQUELIZER_DEV_PASSWORD") {
        Ok(password) => Credentials::password(Password::Given(password.into())),
        Err(_) => Credentials::saved(id),
    }
}

/// Keeps the AI login's password in the Keychain, off the UI thread.
fn keep_password(
    io: &Io,
    id: i64,
    password: Box<str>,
) -> impl Future<Output = Result<(), Box<str>>> + use<> {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || {
            Secrets::CONNECTIONS.set(&db::ai_login_account_for(id), &password)
        })
        .await
    });
    async move {
        match task.await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(error))) => Err(error.to_string().into()),
            _ => Err(concat!(crate::secrets::store_name!(), " didn't answer").into()),
        }
    }
}

/// The AI login's password from the Keychain, off the UI thread.
fn read_password(io: &Io, id: i64) -> impl Future<Output = Result<Box<str>, Box<str>>> + use<> {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.get(&db::ai_login_account_for(id)))
            .await
    });
    async move {
        match task.await {
            Ok(Ok(Ok(Some(password)))) => Ok(password),
            Ok(Ok(Ok(None))) => Err(concat!(
                "Its password isn't in ",
                crate::secrets::store_name!(),
                ". Run or copy the SQL again: it sets a new one."
            )
            .into()),
            Ok(Ok(Err(error))) => Err(error.to_string().into()),
            _ => Err(concat!(crate::secrets::store_name!(), " didn't answer").into()),
        }
    }
}

/// Forgets the AI login's password, off the UI thread.
fn forget_password(io: &Io, id: i64) -> impl Future<Output = ()> + use<> {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || {
            Secrets::CONNECTIONS.delete(&db::ai_login_account_for(id))
        })
        .await
    });
    async move {
        // Nothing to forget is as good as forgotten.
        task.await.ok();
    }
}

impl Settings {
    /// Opens the login page for connection `id`: connects as the person,
    /// reads the schemas, and plans for the ones chosen before.
    pub(super) fn open_login(&mut self, id: i64, cx: &Context<Self>) {
        let Some(conn) = self.conn(id) else {
            self.login = None;
            return;
        };
        let password = match sequelizer_pg::new_password() {
            Ok(password) => password,
            Err(error) => {
                self.login = Some(LoginPage::failed(id, error.to_string().into()));
                return;
            }
        };
        let chosen = conn
            .ai
            .login
            .as_ref()
            .map_or_else(Vec::new, |login| login.schemas.to_vec());
        let target = windows::with_trusted_hosts(windows::target_of(&conn.saved), cx);
        let task = cx.spawn(async move |settings, cx| {
            let target = target.await;
            let opened = cx
                .update(|cx| Connection::open(cx.global::<Io>(), target, credentials(id)))
                .await;
            let listing = match &opened {
                Ok(connection) => Some(connection.objects().await),
                Err(_) => None,
            };
            settings
                .update(cx, |settings, cx| {
                    let Some(page) = settings.login.as_mut().filter(|page| page.id == id) else {
                        return;
                    };
                    page.stage = match (opened, listing) {
                        (Ok(connection), Some(Ok(listing))) => {
                            let schemas: Vec<(Box<str>, usize)> = listing
                                .schemas()
                                .iter()
                                .zip(0_u32..)
                                .map(|(schema, index)| {
                                    (
                                        // Copied: the listing goes away.
                                        schema.name.clone(),
                                        listing.of(index, ObjectKind::Table).len(),
                                    )
                                })
                                .collect();
                            if page.chosen.is_empty()
                                && schemas.iter().any(|(name, _)| &**name == "public")
                            {
                                page.chosen = vec!["public".into()];
                            }
                            Stage::Ready {
                                connection: Box::new(connection),
                                schemas,
                            }
                        }
                        (Err(error), _) | (Ok(_), Some(Err(error))) => {
                            Stage::Failed(error.to_string().into())
                        }
                        (Ok(_), None) => Stage::Failed("the connection closed".into()),
                    };
                    settings.plan_login(cx);
                    cx.notify();
                })
                .ok();
        });
        self.login = Some(LoginPage {
            id,
            stage: Stage::Connecting { _task: task },
            chosen,
            password,
            planned: Planned::Nothing,
            applying: Applying::Idle,
            checks: Checks::NotYet,
        });
    }

    /// Plans the login for the schemas chosen now.
    fn plan_login(&mut self, cx: &Context<Self>) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        let Stage::Ready { connection, .. } = &page.stage else {
            return;
        };
        let role = self
            .saved
            .as_ref()
            .and_then(|saved| saved.connections.iter().find(|c| c.saved.id == page.id))
            .and_then(|conn| conn.ai.login.as_ref())
            .map_or(ROLE, |login| &*login.role);
        let chosen: Vec<&str> = page.chosen.iter().map(AsRef::as_ref).collect();
        let planning = connection.plan_ai_login(role, &chosen, &page.password);
        let id = page.id;
        let task = cx.spawn(async move |settings, cx| {
            let planned = match planning.await {
                Ok(ready) => Planned::Ready(ready),
                Err(error) => Planned::Failed(error.to_string().into()),
            };
            settings
                .update(cx, |settings, cx| {
                    if let Some(page) = settings.login.as_mut().filter(|page| page.id == id) {
                        page.planned = planned;
                        cx.notify();
                    }
                })
                .ok();
        });
        page.planned = Planned::Planning { _task: task };
    }

    fn toggle_schema(&mut self, schema: &str, cx: &mut Context<Self>) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        if let Some(at) = page.chosen.iter().position(|s| &**s == schema) {
            page.chosen.remove(at);
        } else {
            page.chosen.push(schema.into());
        }
        page.applying = Applying::Idle;
        self.plan_login(cx);
        cx.notify();
    }

    /// Runs the plan as the person: keeps the password, runs the SQL,
    /// records it in the audit log, then checks the new login.
    fn run_login(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        if matches!(page.applying, Applying::Busy { .. }) {
            return;
        }
        let Stage::Ready { connection, .. } = &page.stage else {
            return;
        };
        let Planned::Ready(ready) = std::mem::replace(&mut page.planned, Planned::Nothing) else {
            return;
        };
        let Some(conn) = self
            .saved
            .as_ref()
            .and_then(|saved| saved.connections.iter().find(|c| c.saved.id == page.id))
        else {
            return;
        };
        let id = page.id;
        let shown = ready.plan.shown();
        let role = role_of(conn);
        // Copies for the task: the password to keep and to log in with.
        let password = page.password.clone();
        let keeping = keep_password(cx.global::<Io>(), id, page.password.clone());
        let applying = connection.apply_ai_login(ready.plan);
        let chosen = page.chosen.clone();
        let (name, database, user, environment) = (
            conn.saved.name.clone(),
            conn.saved.database.clone(),
            conn.saved.user.clone(),
            conn.saved.environment.protection,
        );
        let target = windows::with_trusted_hosts(windows::target_of(&conn.saved), cx);
        let task = cx.spawn(async move |settings, cx| {
            let outcome = match keeping.await {
                Err(error) => Err(format!(
                    concat!(
                        "The password couldn't be kept in ",
                        crate::secrets::store_name!(),
                        ", so nothing ran: {error}"
                    ),
                    error = error
                )
                .into_boxed_str()),
                Ok(()) => applying
                    .await
                    .map_err(|error| error.to_string().into_boxed_str()),
            };
            let said: Box<str> = match &outcome {
                Ok(()) => "ok".into(),
                Err(error) => error.clone(),
            };
            let ran = outcome.is_ok();
            let recording = cx.update(|cx| {
                let role = role.clone();
                cx.global::<Local>().ask(move |store| {
                    store.audit(&Audit {
                        scope: Scope {
                            connection: &name,
                            database: &database,
                        },
                        actor: Actor::Person,
                        surface: Surface::Admin,
                        sql: &shown,
                        question: None,
                        approved_by: Some(&user),
                        outcome: &said,
                    })?;
                    if ran {
                        let chosen: Vec<&str> = chosen.iter().map(AsRef::as_ref).collect();
                        store.set_ai_login(id, environment, &role, &chosen)?;
                    }
                    Ok::<_, sequelizer_store::Error>(())
                })
            });
            // The audit entry is best kept; the screen says what ran either way.
            recording.await;
            settings
                .update(cx, |settings, cx| {
                    if let Some(page) = settings.login.as_mut().filter(|page| page.id == id) {
                        page.applying = match outcome {
                            Ok(()) => Applying::Done("Ran. Checking the login now."),
                            Err(error) => Applying::Failed(error),
                        };
                    }
                    Self::reload(cx);
                    if ran {
                        settings.check_login(target, &role, Some(password), cx);
                    }
                    cx.notify();
                })
                .ok();
        });
        page.applying = Applying::Busy { _task: task };
        cx.notify();
    }

    /// Copies the plan for a DBA, and keeps the password so the login can
    /// be checked once they have run it.
    fn copy_login(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        let Planned::Ready(ready) = &page.planned else {
            return;
        };
        let Some(conn) = self
            .saved
            .as_ref()
            .and_then(|saved| saved.connections.iter().find(|c| c.saved.id == page.id))
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(ready.plan.for_dba()));
        let id = page.id;
        let role = role_of(conn);
        let environment = conn.saved.environment.protection;
        // The Keychain's own copy.
        let keeping = keep_password(cx.global::<Io>(), id, page.password.clone());
        let chosen = page.chosen.clone();
        let task = cx.spawn(async move |settings, cx| {
            let kept = keeping.await;
            let noted = match &kept {
                Ok(()) => Some(cx.update(|cx| {
                    cx.global::<Local>().ask(move |store| {
                        let chosen: Vec<&str> = chosen.iter().map(AsRef::as_ref).collect();
                        store.set_ai_login(id, environment, &role, &chosen)
                    })
                })),
                Err(_) => None,
            };
            if let Some(noted) = noted {
                // Unsaved, the login page reads as before; the copy still works.
                noted.await;
            }
            settings
                .update(cx, |settings, cx| {
                    if let Some(page) = settings.login.as_mut().filter(|page| page.id == id) {
                        page.applying = match kept {
                            Ok(()) => Applying::Done("Copied. It carries the password's SCRAM verifier, never the password. Once your DBA has run it, press Check."),
                            Err(error) => Applying::Failed(format!(concat!("Copied, but the password couldn't be kept in ", crate::secrets::store_name!(), ": {error}"), error = error).into()),
                        };
                    }
                    Self::reload(cx);
                    cx.notify();
                })
                .ok();
        });
        page.applying = Applying::Busy { _task: task };
        cx.notify();
    }

    /// Logs in as `role` (with `password`, or the Keychain's) and asks the
    /// server what it can do; a login that can only read is marked checked.
    fn check_login(
        &mut self,
        target: impl Future<Output = db::Target> + 'static,
        role: &str,
        password: Option<Box<str>>,
        cx: &Context<Self>,
    ) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        let id = page.id;
        let reading = password
            .is_none()
            .then(|| read_password(cx.global::<Io>(), id));
        // Owned for the task.
        let role: Box<str> = role.into();
        let task = cx.spawn(async move |settings, cx| {
            let password = match (password, reading) {
                (Some(password), _) => Ok(password),
                (None, Some(reading)) => reading.await,
                (None, None) => Err("no password".into()),
            };
            let target = target.await;
            let checked = match password {
                Ok(password) => cx
                    .update(|cx| db::check_ai_login(cx.global::<Io>(), target, &role, password))
                    .await
                    .map_err(|error| error.to_string().into_boxed_str()),
                Err(error) => Err(error),
            };
            let passed = checked
                .as_ref()
                .is_ok_and(|problems| problems.iter().all(|p| !p.blocks()));
            if passed {
                // Unnoted, the next connect checks it again anyway.
                cx.update(|cx| {
                    cx.global::<Local>()
                        .ask(move |store| store.ai_login_checked(id, SystemTime::now()))
                })
                .await;
            }
            settings
                .update(cx, |settings, cx| {
                    if let Some(page) = settings.login.as_mut().filter(|page| page.id == id) {
                        page.checks = match checked {
                            Ok(problems) => Checks::Done(problems),
                            Err(error) => Checks::Failed(error),
                        };
                    }
                    Self::reload(cx);
                    cx.notify();
                })
                .ok();
        });
        page.checks = Checks::Checking { _task: task };
    }

    /// Stops using the AI's login here. The role stays on the server.
    fn stop_login(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.login.as_mut() else {
            return;
        };
        let id = page.id;
        page.checks = Checks::NotYet;
        page.applying = Applying::Idle;
        let forgetting = forget_password(cx.global::<Io>(), id);
        let unsetting = cx
            .global::<Local>()
            .ask(move |store| store.forget_ai_login(id));
        cx.spawn(async move |settings, cx| {
            forgetting.await;
            // Unsaved, the page still shows the login; pressing again retries.
            unsetting.await;
            settings.update(cx, |_, cx| Self::reload(cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// The page: what it may read, the login, its SQL, and its checks.
    pub(super) fn login_page(
        &self,
        saved: &Saved,
        id: i64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let back = Self::back(palette, "AI access", Page::Access, cx);
        let (Some(conn), Some(page)) = (
            saved.connections.iter().find(|c| c.saved.id == id),
            self.login.as_ref().filter(|page| page.id == id),
        ) else {
            return div().child(back);
        };
        let body = match &page.stage {
            Stage::Connecting { .. } => card(palette).child(note(
                palette,
                format!("Connecting to {} as {}…", conn.saved.name, conn.saved.user),
            )),
            Stage::Failed(error) => card(palette)
                .child(heading(palette, "Couldn't connect", ""))
                .child(div().small().mono().child(error.to_string())),
            Stage::Ready { schemas, .. } => div()
                .flex()
                .gap(px(S4))
                .items_start()
                .child(
                    div()
                        .w(px(340.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(S4))
                        .child(schemas_card(page, schemas, palette, cx))
                        .child(facts_card(page, conn, palette)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(S4))
                        .child(sql_card(page, conn, palette, cx))
                        .child(checks_card(page, conn, palette, cx)),
                ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().pt(px(S2)).child(back))
            .child(self.title(
                palette,
                "The AI's own login",
                format!("{} · {}", conn.saved.name, conn.saved.database),
            ))
            .child(div().pb(px(S2)).child(note(
                palette,
                "A PostgreSQL login that can read the schemas you choose and nothing else, so the database stops the AI even if Sequelizer has a bug. Creating it is an Admin action: you run it, or your DBA does.",
            )))
            .child(body)
    }
}

impl LoginPage {
    fn failed(id: i64, error: Box<str>) -> Self {
        Self {
            id,
            stage: Stage::Failed(error),
            chosen: Vec::new(),
            password: "".into(),
            planned: Planned::Nothing,
            applying: Applying::Idle,
            checks: Checks::NotYet,
        }
    }
}

/// The role a plan is for: the one kept for this connection, or the usual.
fn role_of(conn: &Conn) -> Box<str> {
    conn.ai
        .login
        .as_ref()
        .map_or_else(|| ROLE.into(), |login| login.role.clone())
}

/// The schemas it may read, each a checkbox.
fn schemas_card(
    page: &LoginPage,
    schemas: &[(Box<str>, usize)],
    palette: &Palette,
    cx: &Context<Settings>,
) -> Div {
    card(palette)
        .child(heading(palette, "What it may read", ""))
        .children(schemas.iter().enumerate().map(|(i, (name, tables))| {
            let on = page.chosen.iter().any(|s| s == name);
            // Owned by the listener.
            let schema = name.clone();
            div()
                .id(("schema", i))
                .flex()
                .items_center()
                .gap(px(S2))
                .cursor_pointer()
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(rgb(if on { palette.accent } else { palette.border }))
                        .when(on, |d| d.bg(rgb(palette.accent))),
                )
                .child(div().semibold().child(name.to_string()))
                .child(note(
                    palette,
                    crate::units::count(u64::try_from(*tables).unwrap_or(0), "table", "tables"),
                ))
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.toggle_schema(&schema, cx);
                }))
        }))
        .child(note(
            palette,
            "SELECT on every table and view in these, including tables you create later. Nothing in other schemas, even names it can see in the catalog.",
        ))
}

/// The login's name and limits, and where its password is.
fn facts_card(page: &LoginPage, conn: &Conn, palette: &Palette) -> Div {
    let limits = Limits::default();
    let role = conn
        .ai
        .login
        .as_ref()
        .map_or(ROLE, |login| &*login.role)
        .to_owned();
    let facts = [
        ("Role", role),
        ("Connections at once", "2".to_owned()),
        (
            "Statement timeout",
            format!("{} s", limits.statement_timeout.as_secs()),
        ),
        (
            "Lock timeout",
            format!("{} s", limits.lock_timeout.as_secs()),
        ),
        ("Sessions", "read-only by default".to_owned()),
    ];
    card(palette)
        .child(heading(palette, "The login", ""))
        .children(facts.into_iter().map(|(label, value)| {
            div()
                .flex()
                .justify_between()
                .gap(px(S3))
                .small()
                .child(div().text_color(rgb(palette.muted)).child(label))
                .child(div().semibold().child(value))
        }))
        .child(heading(palette, "The password", ""))
        .child(note(
            palette,
            format!(
                concat!("{} random characters, made on this Mac and kept in ", crate::secrets::store_name!(), ". The server receives only a SCRAM verifier, and the SQL you see and audit shows '…' in its place."),
                page.password.len()
            ),
        ))
}

/// The SQL, and running or copying it.
fn sql_card(page: &LoginPage, conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> Div {
    let user = &conn.saved.user;
    let running = matches!(page.applying, Applying::Busy { .. });
    let (title, sql, can_run) = match &page.planned {
        Planned::Ready(ready) => (
            format!(
                "The SQL · {} {}",
                if ready.plan.creates() {
                    "creates"
                } else {
                    "updates"
                },
                role_of(conn)
            ),
            ready.plan.shown(),
            ready.can_create_roles,
        ),
        Planned::Planning { .. } | Planned::Nothing => (
            "The SQL".to_owned(),
            "Reading its grants…".to_owned(),
            false,
        ),
        Planned::Failed(error) => ("The SQL".to_owned(), error.to_string(), false),
    };
    let ready = matches!(page.planned, Planned::Ready(_));
    card(palette)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().semibold().child(title))
                .child(badge("Admin action", palette.warning)),
        )
        .child(
            div()
                .id("login-sql")
                .max_h(px(260.))
                .overflow_y_scroll()
                .p(px(S3))
                .rounded(px(RADIUS))
                .bg(rgb(palette.input))
                .small()
                .mono()
                .child(sql),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    Button::new("login-run", format!("Run as {user}"))
                        .kind(Kind::Primary)
                        .disabled(!can_run || running)
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| settings.run_login(cx))),
                )
                .child(
                    Button::new("login-copy", "Copy for your DBA")
                        .disabled(!ready || running)
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| settings.copy_login(cx))),
                ),
        )
        .when(ready && !can_run, |d| {
            d.child(note(
                palette,
                format!(
                    "{user} cannot create roles (no CREATEROLE). Whoever runs it needs that, and to own the tables or hold GRANT on them."
                ),
            ))
        })
        .when_some(
            match &page.applying {
                Applying::Done(said) => Some((SharedString::from(*said), palette.ok)),
                Applying::Failed(error) => Some((SharedString::from(error.to_string()), palette.danger)),
                _ => None,
            },
            |d, (said, color)| d.child(div().small().text_color(rgb(color)).child(said)),
        )
}

/// The checks of the last login as the AI, and checking again.
fn checks_card(page: &LoginPage, conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> Div {
    let login = conn.ai.login.as_ref();
    let role = login.map_or(ROLE, |login| &*login.role);
    let when = login.and_then(|login| login.checked_at).map_or_else(
        || "not checked yet".to_owned(),
        |at| format!("last: {}", super::ago(at)),
    );
    let rows: Vec<(&'static str, u32, String)> = match &page.checks {
        Checks::NotYet => Vec::new(),
        Checks::Checking { .. } => vec![("…", palette.muted, format!("Logging in as {role}…"))],
        Checks::Failed(error) => vec![("failed", palette.danger, error.to_string())],
        Checks::Done(problems) => check_rows(problems)
            .into_iter()
            .map(|(passed, text)| match passed {
                Verdict::Ok => ("ok", palette.ok, text),
                Verdict::Warning => ("warning", palette.warning, text),
                Verdict::Failed => ("failed", palette.danger, text),
            })
            .collect(),
    };
    let checking = matches!(page.checks, Checks::Checking { .. });
    card(palette)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(heading(palette, "Checked as the AI's login, on every connect", when))
                .child(
                    div()
                        .flex()
                        .gap(px(S2))
                        .when(login.is_some(), |d| {
                            d.child(
                                Button::new("login-check", if checking { "Checking…" } else { "Check" })
                                    .small()
                                    .disabled(checking)
                                    .render(palette)
                                    .on_click(cx.listener(|settings, _, _, cx| {
                                        let Some((target, role)) = settings.login_target(cx) else {
                                            return;
                                        };
                                        settings.check_login(target, &role, None, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("login-stop", "Stop using it")
                                    .small()
                                    .kind(Kind::Quiet)
                                    .render(palette)
                                    .on_click(cx.listener(|settings, _, _, cx| settings.stop_login(cx))),
                            )
                        }),
                ),
        )
        .when(rows.is_empty(), |d| {
            d.child(note(
                palette,
                if login.is_some() {
                    "Press Check to log in as it and ask the server what it can do."
                } else {
                    "Once the SQL has run, Sequelizer logs in as it and asks the server what it can do."
                },
            ))
        })
        .children(rows.into_iter().map(|(tag, color, text)| {
            div()
                .flex()
                .items_start()
                .gap(px(S2))
                .small()
                .child(div().w(px(64.)).flex_none().child(badge(tag, color)))
                .child(div().flex_1().child(text))
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .child(dot(palette.muted, 6.))
                .child(div().flex_1().min_w_0().child(note(
                    palette,
                    "If any check other than a warning fails, the AI stops using this connection and says which one; it never falls back to your login.",
                ))),
        )
}

impl Settings {
    /// Where the login page's connection is, and the AI login's role.
    fn login_target(
        &self,
        cx: &Context<Self>,
    ) -> Option<(impl Future<Output = db::Target> + 'static, Box<str>)> {
        let page = self.login.as_ref()?;
        let conn = self.conn(page.id)?;
        let role = conn.ai.login.as_ref()?.role.clone();
        Some((
            windows::with_trusted_hosts(windows::target_of(&conn.saved), cx),
            role,
        ))
    }
}

/// How one check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Ok,
    Warning,
    Failed,
}

/// Every check the server answered, in the order a person reads them:
/// what passed says so, what didn't says what the login can do.
fn check_rows(problems: &[LoginProblem]) -> Vec<(Verdict, String)> {
    let failed = |found: Vec<String>, ok: &str| -> (Verdict, String) {
        if found.is_empty() {
            (Verdict::Ok, ok.to_owned())
        } else {
            (Verdict::Failed, format!("Fails: {}", found.join("; ")))
        }
    };
    let of = |pick: fn(&LoginProblem) -> bool| -> Vec<String> {
        problems
            .iter()
            .filter(|p| pick(p))
            .map(ToString::to_string)
            .collect()
    };
    let mut rows = vec![
        failed(
            of(|p| {
                matches!(
                    p,
                    LoginProblem::Superuser
                        | LoginProblem::CreatesRoles
                        | LoginProblem::CreatesDatabases
                        | LoginProblem::Replication
                        | LoginProblem::BypassesRowSecurity
                )
            }),
            "Not a superuser; cannot create roles or databases, replicate, or bypass row security",
        ),
        failed(
            of(|p| matches!(p, LoginProblem::MemberOf(_))),
            "Not a member of any role that can do more, nor of pg_signal_backend, pg_read_server_files, pg_monitor and the like",
        ),
        failed(
            of(|p| matches!(p, LoginProblem::Writes { .. })),
            "Can change rows in no table (no INSERT, UPDATE, DELETE or TRUNCATE anywhere)",
        ),
        failed(
            of(|p| matches!(p, LoginProblem::Owns { .. })),
            "Owns no tables or schemas",
        ),
        failed(
            of(|p| matches!(p, LoginProblem::NotReadOnly)),
            "Sessions are read-only by default",
        ),
        failed(
            of(|p| matches!(p, LoginProblem::CreatesSchemas)),
            "Cannot create schemas",
        ),
    ];
    rows.extend(problems.iter().filter_map(|p| match p {
        LoginProblem::CreatesIn(schema) => Some((
            Verdict::Warning,
            format!(
                "Can create objects in schema {schema}. PostgreSQL 14 allows it in public for everyone; the AI's read-only sessions cannot create anything."
            ),
        )),
        _ => None,
    }));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_login_passes_every_check() {
        let rows = check_rows(&[]);
        assert_eq!(rows.len(), 6);
        assert!(rows.iter().all(|(v, _)| *v == Verdict::Ok));
    }

    #[test]
    fn each_problem_fails_its_own_check_and_public_is_only_a_warning() {
        let rows = check_rows(&[
            LoginProblem::Superuser,
            LoginProblem::Writes { tables: 3 },
            LoginProblem::CreatesIn("public".into()),
        ]);
        let verdicts: Vec<Verdict> = rows.iter().map(|(v, _)| *v).collect();
        assert_eq!(
            verdicts,
            [
                Verdict::Failed,
                Verdict::Ok,
                Verdict::Failed,
                Verdict::Ok,
                Verdict::Ok,
                Verdict::Ok,
                Verdict::Warning
            ]
        );
        assert!(rows[0].1.contains("it is a superuser"));
        assert!(rows[2].1.contains("3 tables"));
    }
}
