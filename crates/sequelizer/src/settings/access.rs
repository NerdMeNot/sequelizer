//! Settings › AI access and AI privacy, from the design's `AiAccess` and
//! `Models` (privacy) boards: per saved connection, what the AI may run,
//! what it may read (all its login can, or some schemas and tables), and
//! what the assistant may send. All start at the safe end or the widest
//! read. Going further on production waits for the database's name to be
//! typed; going back never asks. Every change lands in the audit log with
//! the person's login.

use gpui::{
    Context, Div, Entity, Focusable as _, ParentElement, SharedString, Styled, Subscription,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::{AiAccess, AiPrivacy, AiScope, Hue, Personal, SAMPLE_ROWS, Surface};
use sequelizer_pg::Limits;
use sequelizer_store::{Actor, Audit, ConnectionAi, Environment, SavedConnection, Scope};

use super::{Saved, Settings, card, cell, header, heading, note};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, badge, dot, segmented};

/// A saved connection and its AI settings.
#[derive(Debug)]
pub(super) struct Conn {
    pub saved: SavedConnection,
    pub ai: ConnectionAi,
    /// The schemas of its cached catalog, to pick the AI's scope from.
    pub schemas: Box<[Box<str>]>,
}

/// A change to one connection's AI settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    Access(AiAccess),
    Privacy(AiPrivacy),
    Scope(AiScope),
}

/// What the AI may read on one connection, being edited in place.
pub(super) struct Scoping {
    pub id: i64,
    /// Schemas and schema.tables, as typed.
    pub field: Entity<TextField>,
    /// Why the typed text couldn't be read.
    pub error: Option<Box<str>>,
    _events: Subscription,
}

/// A change that lets the AI do or see more of production, waiting for the
/// database's name.
#[derive(Debug, Clone)]
pub(super) struct Raise {
    pub id: i64,
    pub change: Change,
}

/// A level's name, as the screens say it.
pub(super) const fn level_name(access: AiAccess) -> &'static str {
    match access {
        AiAccess::SuggestOnly => "Suggest only",
        AiAccess::Read => "Read",
        AiAccess::DraftWrites => "Draft writes",
    }
}

/// What the assistant may send, in a few words, for the audit log.
fn privacy_words(privacy: AiPrivacy) -> String {
    format!(
        "query text {}, {}, personal columns {}",
        if privacy.query_text {
            "sent"
        } else {
            "not sent"
        },
        if privacy.sends_data() {
            format!("up to {} rows", privacy.sample_rows)
        } else {
            "no rows".to_owned()
        },
        personal_name(privacy.personal).to_lowercase()
    )
}

const fn personal_name(personal: Personal) -> &'static str {
    match personal {
        Personal::Never => "Never",
        Personal::Redacted => "Redacted",
        Personal::Sent => "Sent",
    }
}

/// Seconds, as the screens write a limit.
fn secs(limit: std::time::Duration) -> String {
    format!("{} s", limit.as_secs())
}

/// What the AI reads on `conn`, at its level, and as whom.
fn reads(conn: &Conn) -> String {
    let scope = &conn.ai.scope;
    let what = if scope.is_everything() {
        format!("All {} can read", conn.saved.user)
    } else {
        scope.text()
    };
    if conn.saved.ai_access == AiAccess::SuggestOnly {
        format!("{what} · nothing runs")
    } else {
        format!("{what} · read-only")
    }
}

impl Settings {
    /// The levels, each saved connection's level, and how it is enforced.
    pub(super) fn access_page(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        if let Some(raise) = &self.raise
            && let Some(conn) = saved.connections.iter().find(|c| c.saved.id == raise.id)
        {
            return self.raise_card(conn, &raise.change, palette, cx);
        }
        let limits = Limits::default();
        let levels = [
            (
                "Suggest only",
                "The AI writes SQL as text. Only you run it.",
                "Default on production.",
                ("default", palette.ok),
            ),
            (
                "Read",
                "It runs SELECTs itself, in a read-only session, to answer you.",
                "Default elsewhere. On production you type the database name.",
                ("reads", palette.accent),
            ),
            (
                "Draft writes",
                "It may prepare INSERT, UPDATE, DELETE. Each one waits for your approval.",
                "Off unless you turn it on.",
                ("approval", palette.warning),
            ),
            (
                "Never",
                "Schema changes, Admin actions, ending sessions, settings.",
                "At any level, on any connection. Shown as text to copy.",
                ("always", palette.danger),
            ),
        ];
        let enforced = [
            format!(
                "Every statement the AI runs goes through its own session inside BEGIN READ ONLY, with statement_timeout {}, lock_timeout {} and at most {} rows returned.",
                secs(limits.statement_timeout),
                secs(limits.lock_timeout),
                crate::units::grouped(u64::from(limits.rows))
            ),
            "Some SELECTs act on the server (pg_terminate_backend, pg_cancel_backend, pg_reload_conf, dblink_exec, lo_import). The AI's session refuses them by name; a read-only transaction alone would let them through.".to_owned(),
            "The AI signs in as the connection's login, the one you set it up with, never another. A function defined in the database is refused too: its body isn't in the plan, and that login may be able to do anything.".to_owned(),
            "Where you limit what it reads, a read is refused if it reaches any other table or view, through a join, a subquery or a view: the server's own plan says which it reaches. The assistant is told only of the tables it may read.".to_owned(),
            "Writes are never run from the AI's session. An approved write runs in yours, after you press Approve, one statement at a time.".to_owned(),
            "Everything the AI ran, and every change on this page, is in the audit log on this Mac. The log cannot be edited.".to_owned(),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(
                palette,
                "AI access",
                "What the AI may run, chosen per connection. What it may see is AI privacy. Both start at the safe end.",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .children(levels.into_iter().map(|(name, what, when, (tag, color))| {
                        card(palette)
                            .flex_1()
                            .min_w_0()
                            .gap(px(S1))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().semibold().child(name))
                                    .child(badge(tag, color)),
                            )
                            .child(div().small().child(what))
                            .child(note(palette, when))
                    })),
            )
            .child(self.access_table(saved, palette, cx))
            .child(
                card(palette)
                    .child(heading(palette, "Enforced by the database, not by the prompt", ""))
                    .children(enforced.into_iter().enumerate().map(|(i, text)| {
                        div()
                            .flex()
                            .gap(px(S3))
                            .child(
                                div()
                                    .w(px(18.))
                                    .flex_none()
                                    .semibold()
                                    .tabular()
                                    .text_color(rgb(palette.muted))
                                    .child(format!("{}", i + 1)),
                            )
                            .child(div().flex_1().min_w_0().small().child(text))
                    })),
            )
    }

    /// Every saved connection, its environment and level, and what the AI
    /// reads there.
    fn access_table(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        card(palette)
            .child(header(
                palette,
                &[
                    ("Connection", 160.),
                    ("Environment", 110.),
                    ("The AI may", 290.),
                    ("It reads", 0.),
                ],
            ))
            .when(saved.connections.is_empty(), |d| {
                d.child(note(
                    palette,
                    "No saved connections yet. Connect to a database from Home: each one you save is listed here. One you don't save keeps its environment's defaults.",
                ))
            })
            .children(saved.connections.iter().map(|conn| {
                let id = conn.saved.id;
                let environment = &conn.saved.environment;
                let editing = self.scoping.as_ref().filter(|scoping| scoping.id == id);
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .py(px(S2))
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .child(cell(160.).semibold().truncate().child(conn.saved.name.to_string()))
                    .child(environment_cell(palette, environment))
                    .child(cell(290.).child(segmented(
                        palette,
                        SharedString::from(format!("access-{id}")),
                        AiAccess::ALL.map(|level| (level, level_name(level), None)),
                        conn.saved.ai_access,
                        cx,
                        move |settings, level, window, cx| {
                            settings.ask_change(id, Change::Access(level), window, cx);
                        },
                    )))
                    .child(
                        cell(0.)
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child(reads(conn)),
                            )
                            .when(editing.is_none(), |d| {
                                d.child(
                                    Button::new(
                                        SharedString::from(format!("scope-{id}")),
                                        if conn.ai.scope.is_everything() {
                                            "Limit…"
                                        } else {
                                            "Change…"
                                        },
                                    )
                                    .kind(Kind::Quiet)
                                    .small()
                                    .render(palette)
                                    .on_click(cx.listener(
                                        move |settings, _, window, cx| {
                                            settings.edit_scope(id, window, cx);
                                        },
                                    )),
                                )
                            }),
                    );
                div()
                    .flex()
                    .flex_col()
                    .child(row)
                    .children(editing.map(|scoping| scope_editor(conn, scoping, palette, cx)))
            }))
    }

    /// Opens the scope of connection `id` in place, as it is now.
    pub(super) fn edit_scope(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conn) = self.conn(id) else {
            return;
        };
        let text = conn.ai.scope.text();
        let appearance = self.appearance;
        let field = cx.new(|cx| {
            TextField::new(&text, cx)
                .with_placeholder("billing, public.orders")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&field, |settings, _, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => settings.save_scope(cx),
            FieldEvent::Changed => {
                if let Some(scoping) = &mut settings.scoping {
                    scoping.error = None;
                }
                cx.notify();
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.scoping = Some(Scoping {
            id,
            field,
            error: None,
            _events: events,
        });
        cx.notify();
    }

    /// Puts `schema` in the typed scope, or takes it out.
    fn toggle_schema(&mut self, schema: &str, cx: &mut Context<Self>) {
        let Some(scoping) = &mut self.scoping else {
            return;
        };
        match AiScope::parse(scoping.field.read(cx).text()) {
            Ok(scope) => {
                let text = scope.toggled(schema).text();
                scoping
                    .field
                    .update(cx, |field, cx| field.set_text(&text, cx));
            }
            Err(error) => scoping.error = Some(error.0),
        }
        cx.notify();
    }

    /// Reads the typed scope and asks for it: a wider one on production
    /// waits for the database's name.
    fn save_scope(&mut self, cx: &mut Context<Self>) {
        let Some(scoping) = &mut self.scoping else {
            return;
        };
        match AiScope::parse(scoping.field.read(cx).text()) {
            Ok(scope) => {
                let id = scoping.id;
                self.scoping = None;
                self.ask(id, Change::Scope(scope), cx);
            }
            Err(error) => {
                scoping.error = Some(error.0);
                cx.notify();
            }
        }
    }

    /// What the assistant may send about each saved connection.
    pub(super) fn privacy_page(&self, saved: &Saved, palette: &Palette, cx: &Context<Self>) -> Div {
        if let Some(raise) = &self.raise
            && let Some(conn) = saved.connections.iter().find(|c| c.saved.id == raise.id)
        {
            return self.raise_card(conn, &raise.change, palette, cx);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.title(
                palette,
                "AI privacy",
                "What the assistant may send to the model, per connection. Production starts at the strictest.",
                cx,
            ))
            .child(
                card(palette)
                    .child(header(
                        palette,
                        &[
                            ("Connection", 0.),
                            ("Schema", 70.),
                            ("Query text", 170.),
                            ("Rows and common values", 180.),
                            ("Personal columns", 250.),
                        ],
                    ))
                    .when(saved.connections.is_empty(), |d| {
                        d.child(note(palette, "No saved connections yet."))
                    })
                    .children(
                        saved
                            .connections
                            .iter()
                            .map(|conn| privacy_row(conn, palette, cx)),
                    ),
            )
            .child(note(
                palette,
                "The catalog (names, types, keys, sizes) always goes: the assistant can't help without it. Rows and the common values in statistics go only where allowed. Personal columns are the ones marked Personal in a table's Meaning, or commented [pii] in the database; their values are left out, or replaced with <redacted>, before anything is sent.",
            ))
    }

    /// Asks for `change` on connection `id`: on production, a step up waits
    /// for the database's name; anything else is made at once.
    pub(super) fn ask_change(
        &mut self,
        id: i64,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ask(id, change, cx) {
            self.confirm
                .update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
        }
    }

    /// Makes `change` on connection `id`, or keeps it waiting for the
    /// database's name; returns whether it waits.
    fn ask(&mut self, id: i64, change: Change, cx: &mut Context<Self>) -> bool {
        let Some(conn) = self.conn(id) else {
            return false;
        };
        let protection = conn.saved.environment.protection;
        let asks = match &change {
            Change::Access(level) if *level == conn.saved.ai_access => return false,
            Change::Privacy(privacy) if *privacy == conn.ai.privacy => return false,
            Change::Scope(scope) if *scope == conn.ai.scope => {
                cx.notify();
                return false;
            }
            Change::Access(level) => {
                *level > conn.saved.ai_access && level.needs_typed_confirmation(protection)
            }
            Change::Privacy(privacy) => {
                privacy.needs_typed_confirmation(conn.ai.privacy, protection)
            }
            Change::Scope(scope) => scope.needs_typed_confirmation(&conn.ai.scope, protection),
        };
        if asks {
            self.raise = Some(Raise { id, change });
            self.confirm.update(cx, |field, cx| field.set_text("", cx));
        } else {
            self.make_change(id, change, cx);
        }
        cx.notify();
        asks
    }

    /// Makes the change waiting for the database's name, once it matches.
    pub(super) fn allow(&mut self, cx: &Context<Self>) {
        let Some(raise) = self.raise.take() else {
            return;
        };
        let typed_right = self
            .saved
            .as_ref()
            .and_then(|saved| saved.connections.iter().find(|c| c.saved.id == raise.id))
            .is_some_and(|conn| self.confirm.read(cx).text() == &*conn.saved.database);
        if typed_right {
            self.make_change(raise.id, raise.change, cx);
        } else {
            self.raise = Some(raise);
        }
    }

    /// Saves `change` with its audit entry, then reads everything again.
    fn make_change(&self, id: i64, change: Change, cx: &Context<Self>) {
        let Some(conn) = self.conn(id) else {
            return;
        };
        let protection = conn.saved.environment.protection;
        let what = match &change {
            Change::Access(level) => format!(
                "-- AI access on {}: {} → {}",
                conn.saved.name,
                level_name(conn.saved.ai_access),
                level_name(*level)
            ),
            Change::Privacy(privacy) => format!(
                "-- AI privacy on {}: {} → {}",
                conn.saved.name,
                privacy_words(conn.ai.privacy),
                privacy_words(*privacy)
            ),
            Change::Scope(scope) => format!(
                "-- What the AI may read on {}: {} → {}",
                conn.saved.name,
                conn.ai.scope.words(),
                scope.words()
            ),
        };
        // Copied for the store's thread.
        let (name, database, login) = (
            conn.saved.name.clone(),
            conn.saved.database.clone(),
            conn.saved.user.clone(),
        );
        let saving = cx.global::<Local>().ask(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: &name,
                    database: &database,
                },
                actor: Actor::Person,
                surface: Surface::Work,
                sql: &what,
                question: None,
                approved_by: Some(&login),
                outcome: "ok",
            };
            match change {
                Change::Access(level) => store.set_ai_access(id, level, &audit),
                Change::Privacy(privacy) => store.set_ai_privacy(id, privacy, &audit),
                Change::Scope(scope) => store.set_ai_scope(id, protection, &scope, &audit),
            }
        });
        cx.spawn(async move |settings, cx| {
            // A failure leaves the screen as it was: the reload shows it.
            saving.await;
            settings.update(cx, |_, cx| Self::reload(cx)).ok();
        })
        .detach();
    }

    /// Asks for the database's name before letting the AI do or see more of
    /// production.
    fn raise_card(
        &self,
        conn: &Conn,
        change: &Change,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let database = &conn.saved.database;
        let RaiseWords {
            question,
            today,
            changes,
            never,
            allow,
            keep,
        } = raise_words(conn, change);
        let typed_right = self.confirm.read(cx).text() == &**database;
        let list = |title: &'static str, items: Vec<SharedString>| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(S1))
                .p(px(S3))
                .rounded(px(RADIUS))
                .bg(rgb(palette.input))
                .child(div().small().semibold().child(title))
                .children(
                    items
                        .into_iter()
                        .map(|item| div().small().child(SharedString::from(format!("· {item}")))),
                )
        };
        div().pt(px(S4)).child(
            card(palette)
                .gap(px(S4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(dot(palette.hue(Hue::Red), 8.))
                        .child(div().headline().child(question)),
                )
                .child(div().child(today))
                .child(
                    div()
                        .flex()
                        .gap(px(S3))
                        .child(list(
                            "What changes",
                            changes.into_iter().map(SharedString::from).collect(),
                        ))
                        .child(list(
                            "What never happens",
                            never.into_iter().map(SharedString::from).collect(),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .small()
                                .medium()
                                .text_color(rgb(palette.muted))
                                .child(SharedString::from(format!("Type {database} to confirm"))),
                        )
                        .child(div().w(px(320.)).child(self.confirm.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            Button::new("raise-keep", keep)
                                .render(palette)
                                .on_click(cx.listener(|settings, _, _, cx| {
                                    settings.raise = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("raise-allow", allow)
                                .kind(Kind::Primary)
                                .disabled(!typed_right)
                                .render(palette)
                                .on_click(cx.listener(|settings, _, _, cx| settings.allow(cx))),
                        ),
                )
                .child(note(
                    palette,
                    "Recorded in the audit log with your login and the time. You can lower it again with one click; lowering never asks.",
                )),
        )
    }
}

/// What the raise card says for one change.
struct RaiseWords {
    question: String,
    today: String,
    changes: Vec<String>,
    never: Vec<&'static str>,
    allow: &'static str,
    keep: String,
}

/// The question, what changes and what never happens, for `change`.
fn raise_words(conn: &Conn, change: &Change) -> RaiseWords {
    let name = &conn.saved.name;
    let database = &conn.saved.database;
    let limits = Limits::default();
    let (question, today, changes, never, allow, keep) = match change {
        Change::Access(AiAccess::DraftWrites) => (
            format!("Let the AI draft writes on {name}?"),
            format!(
                "Today the AI may go as far as {}. With Draft writes, it may also prepare changes to rows on production; each waits for you.",
                level_name(conn.saved.ai_access).to_lowercase()
            ),
            vec![
                "The AI may prepare INSERT, UPDATE and DELETE".to_owned(),
                "Each one waits for you to approve it, one at a time".to_owned(),
                "An approved write runs in your session, not the AI's".to_owned(),
                "Reads as before: read-only session, with timeouts".to_owned(),
            ],
            vec![
                "A write running without your approval",
                "Schema changes, Admin actions",
                "Ending other sessions",
                "Running without the timeouts",
            ],
            "Allow drafted writes",
            format!("Keep {}", level_name(conn.saved.ai_access).to_lowercase()),
        ),
        Change::Access(_) => (
            format!("Let the AI run reads on {name}?"),
            format!(
                "Today the AI only writes SQL for you to run. With Read, it runs SELECTs itself to answer questions about {database} on production."
            ),
            vec![
                format!("The AI runs SELECTs on {database} without asking each time"),
                format!(
                    "Read-only session, {} timeout, {} lock timeout",
                    secs(limits.statement_timeout),
                    secs(limits.lock_timeout)
                ),
                format!(
                    "At most {} rows per answer",
                    crate::units::grouped(u64::from(limits.rows))
                ),
                "What it may see still follows AI privacy".to_owned(),
            ],
            vec![
                "INSERT, UPDATE, DELETE (that is Draft writes)",
                "Schema changes, Admin actions",
                "Ending other sessions",
                "Running without the timeouts",
            ],
            "Allow reads",
            "Keep suggest only".to_owned(),
        ),
        Change::Privacy(privacy) => (
            format!("Let the assistant send more of {name}?"),
            format!(
                "Today it sends {}. This sends {}.",
                privacy_words(conn.ai.privacy),
                privacy_words(*privacy)
            ),
            vec![
                if privacy.sends_data() {
                    format!(
                        "Up to {} rows of a table, and common values from statistics, may go to the model",
                        privacy.sample_rows
                    )
                } else {
                    "No rows or values from tables".to_owned()
                },
                match privacy.personal {
                    Personal::Never => "Personal columns' rows are left out".to_owned(),
                    Personal::Redacted => "Personal columns are sent as <redacted>".to_owned(),
                    Personal::Sent => "Personal columns are sent as they are".to_owned(),
                },
                "Every answer can show exactly what was sent".to_owned(),
            ],
            vec![
                "Passwords or keys, from anywhere",
                "Anything to a Sequelizer server: requests go straight to your provider",
            ],
            "Send more",
            "Keep it as it is".to_owned(),
        ),
        Change::Scope(scope) => return scope_words(conn, scope),
    };
    RaiseWords {
        question,
        today,
        changes,
        never,
        allow,
        keep,
    }
}

/// What the raise card says for letting the AI read more: `scope`.
fn scope_words(conn: &Conn, scope: &AiScope) -> RaiseWords {
    RaiseWords {
        question: format!("Let the AI read more of {}?", conn.saved.name),
        today: format!(
            "Today it may read {}. This lets it read {}.",
            conn.ai.scope.words(),
            scope.words()
        ),
        changes: vec![
            if scope.is_everything() {
                format!("Its reads reach every table {} can read", conn.saved.user)
            } else {
                format!("Its reads reach {}", scope.text())
            },
            "The assistant is told of those tables, names and columns".to_owned(),
            "Reads as before: read-only session, with timeouts".to_owned(),
            "What it may see of rows still follows AI privacy".to_owned(),
        ],
        never: vec![
            "INSERT, UPDATE, DELETE without your approval",
            "Schema changes, Admin actions",
            "Another login: it is always the connection's own",
        ],
        allow: "Allow it",
        keep: "Keep it as it is".to_owned(),
    }
}

/// What the AI may read on `conn`, being changed: the typed schemas and
/// tables, the cached schemas to press, and Save.
fn scope_editor(conn: &Conn, scoping: &Scoping, palette: &Palette, cx: &Context<Settings>) -> Div {
    let typed = AiScope::parse(scoping.field.read(cx).text()).ok();
    let chosen = typed.as_ref().unwrap_or(&conn.ai.scope);
    let user = &conn.saved.user;
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .my(px(S2))
        .p(px(S3))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .child(
            div()
                .small()
                .semibold()
                .child(format!("What the AI may read on {}", conn.saved.name)),
        )
        .child(note(
            palette,
            format!(
                "Schemas, or schema.table, separated by commas. Leave it empty for all {user} can read. The assistant is told only of these tables, and a read that reaches any other is refused."
            ),
        ))
        .child(div().max_w(px(560.)).child(scoping.field.clone()))
        .when(!conn.schemas.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(conn.schemas.iter().enumerate().map(|(i, schema)| {
                        let on = chosen.has_schema(schema);
                        // The chip's own copy of the name, for its click.
                        let name: Box<str> = schema.clone();
                        div()
                            .id(SharedString::from(format!("scope-schema-{i}")))
                            .px(px(8.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded(px(11.))
                            .border_1()
                            .border_color(rgb(if on { palette.accent } else { palette.border }))
                            .bg(rgb(if on { palette.accent } else { palette.work }))
                            .text_color(rgb(if on { palette.on_accent } else { palette.work_text }))
                            .caption()
                            .cursor_pointer()
                            .child(schema.to_string())
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.toggle_schema(&name, cx);
                            }))
                    })),
            )
        })
        .children(scoping.error.as_ref().map(|error| {
            div()
                .small()
                .text_color(rgb(palette.danger))
                .child(error.to_string())
        }))
        .child(
            div()
                .flex()
                .gap(px(S2))
                .child(
                    Button::new("scope-save", "Save")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| settings.save_scope(cx))),
                )
                .child(
                    Button::new("scope-cancel", "Cancel")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.scoping = None;
                            cx.notify();
                        })),
                ),
        )
}

/// An environment, with its colour.
pub(super) fn environment_cell(palette: &Palette, environment: &Environment) -> Div {
    cell(110.)
        .flex()
        .items_center()
        .gap(px(6.))
        .small()
        .child(dot(palette.hue(environment.hue), 7.))
        .child(environment.name.to_string())
}

/// One connection's privacy: three choices, the schema always sent.
fn privacy_row(conn: &Conn, palette: &Palette, cx: &Context<Settings>) -> Div {
    let id = conn.saved.id;
    let now = conn.ai.privacy;
    let ask = move |settings: &mut Settings,
                    privacy: AiPrivacy,
                    window: &mut Window,
                    cx: &mut Context<Settings>| {
        settings.ask_change(id, Change::Privacy(privacy), window, cx);
    };
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .py(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(
            cell(0.)
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot(palette.hue(conn.saved.environment.hue), 7.))
                .child(
                    div()
                        .semibold()
                        .truncate()
                        .child(conn.saved.name.to_string()),
                ),
        )
        .child(
            cell(70.)
                .small()
                .text_color(rgb(palette.ok))
                .child("always"),
        )
        .child(cell(170.).child(segmented(
            palette,
            SharedString::from(format!("text-{id}")),
            [(true, "Sent", None), (false, "Not sent", None)],
            now.query_text,
            cx,
            move |settings, query_text, window, cx| {
                ask(settings, AiPrivacy { query_text, ..now }, window, cx);
            },
        )))
        .child(cell(180.).child(segmented(
            palette,
            SharedString::from(format!("rows-{id}")),
            [(0, "None", None), (SAMPLE_ROWS, "Up to 50", None)],
            now.sample_rows,
            cx,
            move |settings, sample_rows, window, cx| {
                ask(settings, AiPrivacy { sample_rows, ..now }, window, cx);
            },
        )))
        .child(cell(250.).child(segmented(
            palette,
            SharedString::from(format!("personal-{id}")),
            Personal::ALL.map(|p| (p, personal_name(p), None)),
            now.personal,
            cx,
            move |settings, personal, window, cx| {
                ask(settings, AiPrivacy { personal, ..now }, window, cx);
            },
        )))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::Protection;

    use super::*;

    #[test]
    fn the_rows_choice_says_the_number_it_sends() {
        // The segmented control's label is fixed text.
        assert_eq!(SAMPLE_ROWS, 50);
    }

    #[test]
    fn privacy_reads_as_words_for_the_audit_log() {
        assert_eq!(
            privacy_words(AiPrivacy::default_for(Protection::Protected)),
            "query text sent, no rows, personal columns never"
        );
        assert_eq!(
            privacy_words(AiPrivacy::default_for(Protection::Shared)),
            "query text sent, up to 50 rows, personal columns redacted"
        );
    }
}
